//! A stand-in for `OpenAI`'s Realtime API, for tests.

use std::sync::{Arc, Mutex, PoisonError};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use futures::{SinkExt as _, StreamExt as _};
use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::{
    accept_hdr_async,
    tungstenite::{
        Error, Message,
        handshake::server::{Request, Response},
    },
};

/// What the server does after it was asked to speak.
#[derive(Clone)]
pub(crate) enum Step {
    Send(Value),
    /// The connection is gone, without a goodbye.
    Break,
    Silence,
}

/// One connection, as the server saw it.
#[derive(Clone, Default)]
pub(crate) struct Asked {
    pub(crate) path: String,
    pub(crate) authorization: String,
    pub(crate) messages: Vec<Value>,
}

pub(crate) struct RealtimeStandIn {
    pub(crate) origin: String,
    asked: Arc<Mutex<Vec<Asked>>>,
}

/// The events of a completed speech, the transcript before the last piece of audio.
pub(crate) fn reading(transcript: &str, pieces: &[&[u8]]) -> Vec<Step> {
    let mut steps = vec![
        json!({"type": "response.created", "response": {"status": "in_progress"}}),
        json!({"type": "response.output_audio_transcript.done", "transcript": transcript}),
    ];
    steps.extend(pieces.iter().map(
        |piece| json!({"type": "response.output_audio.delta", "delta": STANDARD.encode(piece)}),
    ));
    steps.push(json!({"type": "response.done", "response": {"status": "completed", "status_details": null}}));
    steps.into_iter().map(Step::Send).collect()
}

impl RealtimeStandIn {
    pub(crate) async fn start(script: Vec<Step>) -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let origin = format!("http://{}", listener.local_addr()?);
        let asked = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&asked);
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(serve(stream, script.clone(), Arc::clone(&seen)));
            }
        });
        Ok(Self { origin, asked })
    }

    pub(crate) fn asked(&self) -> Vec<Asked> {
        self.asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

async fn serve(
    stream: TcpStream,
    script: Vec<Step>,
    seen: Arc<Mutex<Vec<Asked>>>,
) -> Result<(), Error> {
    let mut asked = Asked::default();
    #[allow(clippy::result_large_err, reason = "the shape tungstenite asks for")]
    let note = |request: &Request, response: Response| {
        asked.path = request.uri().to_string();
        let authorization = request.headers().get("authorization");
        asked.authorization = authorization
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        Ok(response)
    };
    let mut socket = accept_hdr_async(stream, note).await?;
    socket
        .send(Message::text(
            json!({"type": "session.created"}).to_string(),
        ))
        .await?;
    while let Some(message) = socket.next().await {
        let Message::Text(text) = message? else {
            continue;
        };
        let message: Value = serde_json::from_str(text.as_str()).unwrap_or_default();
        let speak = message["type"] == "response.create";
        asked.messages.push(message);
        if speak {
            break;
        }
    }
    seen.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(asked);
    for step in script {
        match step {
            Step::Send(event) => socket.send(Message::text(event.to_string())).await?,
            Step::Break => return Ok(()),
            Step::Silence => std::future::pending().await,
        }
    }
    // Until the caller hangs up.
    while let Some(Ok(_)) = socket.next().await {}
    Ok(())
}
