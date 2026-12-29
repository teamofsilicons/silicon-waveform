//! Asks the real Gemini API for a few short speeches with Waveform's own code, and writes one of them down again.
//! The first three say the same sentence: Waveform's default voice and the two voices that came next.
//!
//! ```sh
//! WAVEFORM_GEMINI_API_KEY=... cargo run --example gemini_voice -- FOLDER
//! ```
//!
//! It costs less than one cent and needs `ffmpeg`. The key is never printed. The MP3s are in FOLDER afterwards. With
//! `store: false` none of these requests may show up under Logs in Google AI Studio.

use std::{path::PathBuf, time::Instant};

use anyhow::{Context as _, Result};
use silicon_waveform::{
    application::ports::{AudioNormalizer as _, SpeechToTextProvider, TextToSpeechProvider},
    domain::{
        identity::RequestId,
        media::{MediaSizeLimit, SourceMedia, SourceMediaType},
        speech::{SpeechText, SttProviderRequest, TtsProviderRequest},
        tts_options::{GeminiTtsOptions, TtsProviderOptions},
        voice::ProviderVoice,
    },
    infrastructure::{
        audio::{AudioNormalizerConfig, FfmpegAudioNormalizer},
        providers::{
            GEMINI_STT_MODEL, GEMINI_TTS_MODEL, GeminiConfig, GeminiProvider, ProviderHttpConfig,
        },
    },
};

#[tokio::main]
async fn main() -> Result<()> {
    let key = std::env::var("WAVEFORM_GEMINI_API_KEY").context("set WAVEFORM_GEMINI_API_KEY")?;
    let folder = PathBuf::from(std::env::args().nth(1).context("name a folder")?);
    std::fs::create_dir_all(&folder)?;
    let mut http =
        ProviderHttpConfig::new("https://generativelanguage.googleapis.com/v1beta".parse()?);
    http.timeout = std::time::Duration::from_secs(60);
    let provider = GeminiProvider::new(
        reqwest::Client::new(),
        key.into(),
        GeminiConfig {
            tts_http: http.clone(),
            stt_http: http,
            tts_model: GEMINI_TTS_MODEL.to_owned(),
            stt_model: GEMINI_STT_MODEL.to_owned(),
            voice: "Algieba".to_owned(),
        },
    );
    let ffmpeg = FfmpegAudioNormalizer::new(AudioNormalizerConfig::new("ffmpeg"));

    let directions = GeminiTtsOptions {
        director_notes: Some("Warm, relaxed delivery".to_owned()),
        scene: Some("A quiet evening at home".to_owned()),
        ..Default::default()
    };
    // The last one is a language Google doesn't list for this model.
    let same = "Good evening, and welcome. Your table is ready, and there is no hurry at all.";
    let samples = [
        ("algieba", "Algieba", same, None, None),
        ("umbriel", "Umbriel", same, None, None),
        ("algenib", "Algenib", same, None, None),
        (
            "algieba-directed",
            "Algieba",
            "Welcome home. <short pause> How was your day?",
            Some("en"),
            Some(directions),
        ),
        (
            "algieba-swedish",
            "Algieba",
            "Hej och välkommen hem.",
            Some("sv"),
            None,
        ),
    ];
    let mut first = None;
    for (name, voice, text, language, gemini) in samples {
        let id = RequestId::new(uuid::Uuid::new_v4())?;
        let began = Instant::now();
        let request = TtsProviderRequest {
            fixture_voice: None,
            text: SpeechText::new(text.to_owned())?,
            language: language.map(str::parse).transpose()?,
            voice: Some(ProviderVoice::Gemini(voice.to_owned())),
            options: TtsProviderOptions {
                gemini,
                ..Default::default()
            },
        };
        let spoken = match TextToSpeechProvider::synthesize(&provider, request, id).await {
            Ok(audio) => audio,
            Err(error) => {
                println!("{name}: FAILED, {error:?}");
                continue;
            }
        };
        let took = began.elapsed().as_millis();
        let format = spoken.format();
        let mp3 = ffmpeg.normalize_to_mp3(spoken, id).await?;
        let file = folder.join(format!("{name}.mp3"));
        std::fs::write(&file, mp3.bytes())?;
        println!("{name}: {took} ms, {format:?}, {}", file.display());
        first.get_or_insert_with(|| mp3.bytes().clone());
    }

    let recording = first.context("no speech was made")?;
    let written = SpeechToTextProvider::transcribe(
        &provider,
        SttProviderRequest {
            media: SourceMedia::new(SourceMediaType::Mpeg, recording, MediaSizeLimit::default())?,
            language: Some("en".parse()?),
        },
        RequestId::new(uuid::Uuid::new_v4())?,
    )
    .await
    .map_err(|error| anyhow::anyhow!("transcript: {error:?}"))?;
    println!("written down again: {}", written.transcript.as_str());
    Ok(())
}
