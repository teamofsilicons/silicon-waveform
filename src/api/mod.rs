//! Axum delivery layer for the public and operational Waveform APIs.

pub mod error;
pub mod headers;
pub mod middleware;
pub mod model;

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, RawQuery, State, rejection::JsonRejection},
    middleware as axum_middleware,
    response::{IntoResponse as _, Response},
    routing::{get, post},
};
use http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use serde::Serialize;
use tower_http::sensitive_headers::SetSensitiveRequestHeadersLayer;

use crate::{
    application::{
        ports::{AudioNormalizer, IdempotencyStore},
        service::{ServiceResponse, SpeechRequestContext, WaveformService},
    },
    config::ServerSettings,
    domain::{
        capabilities::Capabilities,
        error::WaveformError,
        identity::RequestId,
        speech::{SpeechValidationError, SttResult, TtsResult},
    },
    shutdown::Stopping,
};

use self::{
    error::ApiError,
    headers::{HeaderError, SpeechHeaders},
    model::{
        CapabilitiesResponseBody, RequestBodyError, SttRequestBody, SttResponseBody,
        TtsRequestBody, TtsResponseBody,
    },
};

const REQUEST_ID_HEADER: &str = "x-request-id";
const REPLAYED_HEADER: &str = "idempotency-replayed";
const READINESS_MAX_IN_FLIGHT: usize = 8;
const PUBLIC_CONTROL_DEADLINE: Duration = Duration::from_secs(10);
const TRANSPORT_DEADLINE_ALLOWANCE: Duration = Duration::from_secs(5);
const DATABASE_PROBE_INTERVAL: Duration = Duration::from_secs(1);
const DATABASE_PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// Dependencies and deadlines shared by request handlers.
#[derive(Clone)]
pub struct ApiState {
    control: Option<Arc<crate::control::ControlState>>,
    service: Arc<WaveformService>,
    readiness: ReadinessChecks,
    tts_deadline: Duration,
    stt_deadline: Duration,
    stopping: Stopping,
    database: Arc<DatabaseProbe>,
    pub(crate) health: Arc<HealthMetrics>,
}

pub(crate) struct HealthMetrics {
    started: Instant,
    requests_total: AtomicU64,
    requests_by_endpoint: Mutex<HashMap<String, u64>>,
}
impl HealthMetrics {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            started: Instant::now(),
            requests_total: AtomicU64::new(0),
            requests_by_endpoint: Mutex::new(HashMap::new()),
        })
    }
    fn record(&self, endpoint: &str) {
        self.requests_total.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut counts) = self.requests_by_endpoint.lock() {
            *counts.entry(endpoint.to_owned()).or_default() += 1;
        }
    }
    fn snapshot(&self) -> serde_json::Value {
        let memory_used = proc_kb("VmRSS");
        let memory_total = proc_kb_from("/proc/meminfo", "MemTotal");
        let (storage_used, storage_total) = std::process::Command::new("df")
            .args(["-Pk", "."])
            .output()
            .ok()
            .and_then(|output| String::from_utf8(output.stdout).ok())
            .and_then(|text| text.lines().last().map(str::to_owned))
            .and_then(|line| {
                let fields: Vec<_> = line.split_whitespace().collect();
                Some((
                    fields.get(2)?.parse::<u64>().ok()? * 1024,
                    fields.get(1)?.parse::<u64>().ok()? * 1024,
                ))
            })
            .map(|(used, total)| (Some(used), Some(total)))
            .unwrap_or((None, None));
        let requests_by_endpoint = self
            .requests_by_endpoint
            .lock()
            .map(|counts| counts.clone())
            .unwrap_or_default();
        serde_json::json!({"status":"ok", "service":"silicon-waveform", "uptime_seconds":self.started.elapsed().as_secs(), "memory":{"used_bytes":memory_used.map(|value| value * 1024),"total_bytes":memory_total.map(|value| value * 1024)}, "storage":{"used_bytes":storage_used,"total_bytes":storage_total}, "requests_total":self.requests_total.load(Ordering::Relaxed), "requests_by_endpoint":requests_by_endpoint, "process":{"pid":std::process::id()}})
    }
}
fn proc_kb(key: &str) -> Option<u64> {
    proc_kb_from("/proc/self/status", key)
}
fn proc_kb_from(path: &str, key: &str) -> Option<u64> {
    std::fs::read_to_string(path)
        .ok()?
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            (name == key)
                .then(|| value.split_whitespace().next()?.parse::<u64>().ok())
                .flatten()
        })
}

impl ApiState {
    /// Constructs immutable handler state.
    #[must_use]
    pub fn new(
        service: Arc<WaveformService>,
        readiness: ReadinessChecks,
        tts_deadline: Duration,
        stt_deadline: Duration,
    ) -> Self {
        Self {
            control: None,
            service,
            database: Arc::new(DatabaseProbe::new(readiness.idempotency.clone())),
            readiness,
            tts_deadline,
            stt_deadline,
            stopping: Stopping::default(),
            health: HealthMetrics::new(),
        }
    }

    /// Follows the process while it stops.
    #[must_use]
    pub fn with_stopping(mut self, stopping: Stopping) -> Self {
        self.stopping = stopping;
        self
    }

    /// Runs one speech request within its deadline, as long as this copy can still finish it.
    #[allow(clippy::result_large_err)] // at most once per speech request
    async fn within<T>(
        &self,
        deadline: Duration,
        request_id: RequestId,
        work: impl Future<Output = Result<T, WaveformError>>,
    ) -> Result<T, ApiError> {
        tokio::select! {
            biased;
            finished = tokio::time::timeout(deadline, work) => match finished {
                Ok(Ok(value)) => Ok(value),
                Ok(Err(error)) => Err(ApiError::from_waveform(error, request_id)),
                Err(_) => Err(ApiError::request_timeout(request_id)),
            },
            () = self.stopping.interrupted() => Err(ApiError::stopping(request_id)),
        }
    }

    /// Adds durable product routes to the shared HTTP safety layers.
    #[must_use]
    pub fn with_control(mut self, control: Arc<crate::control::ControlState>) -> Self {
        self.control = Some(control);
        self
    }
}

/// Answers `/readyz`: whether the database answers, asked at most once a second however often the
/// address is called. Silicon Accounts, Briefcase, `FFmpeg` and the speech providers play no part.
struct DatabaseProbe {
    database: Arc<dyn IdempotencyStore>,
    last: tokio::sync::Mutex<Option<(Instant, bool)>>,
}

impl DatabaseProbe {
    fn new(database: Arc<dyn IdempotencyStore>) -> Self {
        Self {
            database,
            last: tokio::sync::Mutex::new(None),
        }
    }

    async fn answers(&self) -> bool {
        let mut last = self.last.lock().await;
        if let Some((asked, answered)) = *last
            && asked.elapsed() < DATABASE_PROBE_INTERVAL
        {
            return answered;
        }
        let answered = matches!(
            tokio::time::timeout(DATABASE_PROBE_TIMEOUT, self.database.check_ready()).await,
            Ok(Ok(()))
        );
        *last = Some((Instant::now(), answered));
        answered
    }
}

/// Non-billable authoritative readiness checks.
#[derive(Clone)]
pub struct ReadinessChecks {
    idempotency: Arc<dyn IdempotencyStore>,
    audio_normalizer: Arc<dyn AudioNormalizer>,
    provider_chains_configured: bool,
    dependency_contracts_available: bool,
}

impl ReadinessChecks {
    /// Constructs checks with composition-time provider and contract status.
    #[must_use]
    pub const fn new(
        idempotency: Arc<dyn IdempotencyStore>,
        audio_normalizer: Arc<dyn AudioNormalizer>,
        provider_chains_configured: bool,
        dependency_contracts_available: bool,
    ) -> Self {
        Self {
            idempotency,
            audio_normalizer,
            provider_chains_configured,
            dependency_contracts_available,
        }
    }

    async fn is_ready(&self) -> bool {
        if !self.provider_chains_configured || !self.dependency_contracts_available {
            return false;
        }
        let (database, audio) = tokio::join!(
            self.idempotency.check_ready(),
            self.audio_normalizer.check_ready()
        );
        database.is_ok() && audio.is_ok()
    }
}

/// Builds the complete public router with bounded admission and request bodies.
pub fn router(state: ApiState, server: &ServerSettings) -> Router {
    let limiters =
        middleware::AdmissionLimiters::new(server.max_in_flight.get(), READINESS_MAX_IN_FLIGHT);
    let request_deadlines = middleware::RequestDeadlines::new(
        server.tts_deadline,
        server.stt_deadline,
        PUBLIC_CONTROL_DEADLINE,
        TRANSPORT_DEADLINE_ALLOWANCE,
    );
    let sensitive_headers = [
        header::AUTHORIZATION,
        HeaderName::from_static("idempotency-key"),
        HeaderName::from_static("x-accounts-signature"),
        // Retired IAM-era credentials are still redacted if an old client sends them.
        HeaderName::from_static("x-iam-obo-access-token"),
        HeaderName::from_static("x-iam-obo-access-proof"),
    ];

    let control = state.control.clone();
    let stopping = state.stopping.clone();
    let health_state = state.clone();
    let router = Router::new()
        .route("/api/v1/tts", post(synthesize))
        .route("/api/v1/stt", post(transcribe))
        .route("/api/v1/capabilities", get(capabilities))
        .route("/health/live", get(liveness))
        .route("/health", get(health))
        .route("/health/ready", get(readiness))
        .route("/healthz", get(alive))
        .route("/readyz", get(can_work))
        .method_not_allowed_fallback(method_not_allowed)
        .fallback(not_found)
        .with_state(state);
    let router = if let Some(control) = control {
        router.merge(crate::control::router(control.clone())).layer(
            axum_middleware::from_fn_with_state(control, crate::control::contracts::negotiate),
        )
    } else {
        router
    };
    router
        .layer(axum_middleware::from_fn_with_state(
            stopping,
            middleware::close_when_stopping,
        ))
        .layer(DefaultBodyLimit::max(server.json_body_limit))
        .layer(axum_middleware::from_fn_with_state(
            limiters,
            middleware::admission,
        ))
        .layer(axum_middleware::from_fn_with_state(
            request_deadlines,
            middleware::enforce_request_deadline,
        ))
        .layer(axum_middleware::from_fn(middleware::catch_panic))
        .layer(axum_middleware::from_fn(middleware::trace_request))
        .layer(axum_middleware::from_fn_with_state(
            health_state,
            middleware::count_requests,
        ))
        .layer(SetSensitiveRequestHeadersLayer::new(sensitive_headers))
        .layer(axum_middleware::from_fn(middleware::request_id))
}

async fn health(State(state): State<ApiState>) -> Json<serde_json::Value> {
    Json(state.health.snapshot())
}

async fn synthesize(
    State(state): State<ApiState>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    body: Result<Json<TtsRequestBody>, JsonRejection>,
) -> Response {
    let candidate_request_id = headers::request_id(&headers);
    if headers::names_an_account(query.as_deref()) {
        return ApiError::speech_runs_as_yourself(candidate_request_id).into_response();
    }
    let headers = match SpeechHeaders::parse(&headers) {
        Ok(headers) => headers,
        Err(error) => return header_error(&error, candidate_request_id).into_response(),
    };
    let request = match body {
        Ok(Json(body)) => match body.into_domain() {
            Ok(request) => request,
            Err(error) => return body_error(&error, headers.request_id).into_response(),
        },
        Err(error) => return json_error(&error, headers.request_id).into_response(),
    };
    if request
        .provider_order
        .as_ref()
        .is_some_and(std::vec::Vec::is_empty)
    {
        return ApiError::invalid_request(headers.request_id).into_response();
    }
    let request_id = headers.request_id;
    let context = SpeechRequestContext {
        request_id,
        credentials: headers.credentials,
        idempotency_key: headers.idempotency_key,
    };
    let work = state.service.synthesize(context, request);
    match state.within(state.tts_deadline, request_id, work).await {
        Ok(response) => tts_success(response),
        Err(error) => error.into_response(),
    }
}

async fn transcribe(
    State(state): State<ApiState>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    body: Result<Json<SttRequestBody>, JsonRejection>,
) -> Response {
    let candidate_request_id = headers::request_id(&headers);
    if headers::names_an_account(query.as_deref()) {
        return ApiError::speech_runs_as_yourself(candidate_request_id).into_response();
    }
    let headers = match SpeechHeaders::parse(&headers) {
        Ok(headers) => headers,
        Err(error) => return header_error(&error, candidate_request_id).into_response(),
    };
    let request = match body {
        Ok(Json(body)) => match body.into_domain() {
            Ok(request) => request,
            Err(error) => return body_error(&error, headers.request_id).into_response(),
        },
        Err(error) => return json_error(&error, headers.request_id).into_response(),
    };
    if request
        .provider_order
        .as_ref()
        .is_some_and(std::vec::Vec::is_empty)
    {
        return ApiError::invalid_request(headers.request_id).into_response();
    }
    let request_id = headers.request_id;
    let context = SpeechRequestContext {
        request_id,
        credentials: headers.credentials,
        idempotency_key: headers.idempotency_key,
    };
    let work = state.service.transcribe(context, request);
    match state.within(state.stt_deadline, request_id, work).await {
        Ok(response) => stt_success(response),
        Err(error) => error.into_response(),
    }
}

async fn capabilities(headers: HeaderMap) -> Response {
    let request_id = headers::request_id(&headers);
    let mut response =
        Json(CapabilitiesResponseBody::from(Capabilities::current())).into_response();
    insert_request_id(&mut response, request_id);
    response
}

async fn liveness(headers: HeaderMap) -> Response {
    let request_id = headers::request_id(&headers);
    health_response(StatusCode::OK, "live", request_id)
}

/// `/healthz`: the program runs. Asks nobody.
async fn alive(headers: HeaderMap) -> Response {
    health_response(StatusCode::OK, "ok", headers::request_id(&headers))
}

/// `/readyz`: this copy can take requests, so it is not stopping and its database answers.
async fn can_work(State(state): State<ApiState>, headers: HeaderMap) -> Response {
    let request_id = headers::request_id(&headers);
    if state.stopping.is_draining() {
        health_response(StatusCode::SERVICE_UNAVAILABLE, "stopping", request_id)
    } else if state.database.answers().await {
        health_response(StatusCode::OK, "ready", request_id)
    } else {
        health_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "database_unavailable",
            request_id,
        )
    }
}

async fn readiness(State(state): State<ApiState>, headers: HeaderMap) -> Response {
    let request_id = headers::request_id(&headers);
    if state.readiness.is_ready().await {
        health_response(StatusCode::OK, "ready", request_id)
    } else {
        ApiError::not_ready(request_id).into_response()
    }
}

async fn not_found(headers: HeaderMap) -> Response {
    ApiError::not_found(headers::request_id(&headers)).into_response()
}

async fn method_not_allowed(headers: HeaderMap) -> Response {
    ApiError::method_not_allowed(headers::request_id(&headers)).into_response()
}

fn tts_success(response: ServiceResponse<TtsResult>) -> Response {
    let request_id = response.result.request_id;
    success_response(
        TtsResponseBody::from(response.result),
        request_id,
        response.replayed,
    )
}

fn stt_success(response: ServiceResponse<SttResult>) -> Response {
    let request_id = response.result.request_id;
    success_response(
        SttResponseBody::from(response.result),
        request_id,
        response.replayed,
    )
}

fn success_response<T: Serialize>(body: T, request_id: RequestId, replayed: bool) -> Response {
    let mut response = Json(body).into_response();
    response.headers_mut().insert(
        REPLAYED_HEADER,
        HeaderValue::from_static(if replayed { "true" } else { "false" }),
    );
    insert_request_id(&mut response, request_id);
    response
}

fn health_response(status: StatusCode, value: &'static str, request_id: RequestId) -> Response {
    let mut response = (status, Json(HealthBody { status: value })).into_response();
    insert_request_id(&mut response, request_id);
    response
}

fn insert_request_id(response: &mut Response, request_id: RequestId) {
    if let Ok(value) = HeaderValue::from_str(&request_id.to_string()) {
        response.headers_mut().insert(REQUEST_ID_HEADER, value);
    }
}

fn header_error(error: &HeaderError, request_id: RequestId) -> ApiError {
    match error {
        HeaderError::Credentials(failure) => ApiError::authentication(*failure, request_id),
        HeaderError::MissingHeader(_)
        | HeaderError::InvalidHeader(_)
        | HeaderError::DuplicateHeader(_)
        | HeaderError::InvalidIdempotencyKey => ApiError::invalid_request(request_id),
    }
}

fn body_error(error: &RequestBodyError, request_id: RequestId) -> ApiError {
    match error {
        RequestBodyError::InvalidProviderOptions(message) => {
            ApiError::invalid_options(message, request_id)
        }
        RequestBodyError::Speech(SpeechValidationError::TextTooLong { .. }) => {
            ApiError::payload_too_large(request_id)
        }
        RequestBodyError::Speech(_)
        | RequestBodyError::Language(_)
        | RequestBodyError::Media(_)
        | RequestBodyError::InvalidFileUrl
        | RequestBodyError::InvalidVoiceProfile => ApiError::invalid_request(request_id),
    }
}

fn json_error(error: &JsonRejection, request_id: RequestId) -> ApiError {
    if error.status() == StatusCode::PAYLOAD_TOO_LARGE {
        ApiError::payload_too_large(request_id)
    } else {
        ApiError::invalid_request(request_id)
    }
}

#[derive(Debug, Serialize)]
struct HealthBody {
    status: &'static str,
}

#[cfg(test)]
mod tests {
    use axum::body::to_bytes;
    use http::HeaderValue;
    use serde_json::{Value, json};
    use uuid::Uuid;

    use super::{REPLAYED_HEADER, REQUEST_ID_HEADER, success_response};
    use crate::domain::identity::RequestId;

    #[tokio::test]
    async fn successful_replay_uses_the_canonical_id_in_header_and_body()
    -> Result<(), Box<dyn std::error::Error>> {
        let canonical_request_id = RequestId::new(Uuid::from_u128(42))?;
        let response = success_response(
            json!({ "request_id": canonical_request_id }),
            canonical_request_id,
            true,
        );
        let canonical_request_id_text = canonical_request_id.to_string();
        let canonical_request_id_header = HeaderValue::from_str(&canonical_request_id_text)?;

        assert_eq!(
            response.headers().get(REQUEST_ID_HEADER),
            Some(&canonical_request_id_header)
        );
        assert_eq!(
            response.headers().get(REPLAYED_HEADER),
            Some(&HeaderValue::from_static("true"))
        );
        let body = to_bytes(response.into_body(), 1_024).await?;
        let body = serde_json::from_slice::<Value>(&body)?;
        assert_eq!(
            body.get("request_id").and_then(Value::as_str),
            Some(canonical_request_id_text.as_str())
        );
        Ok(())
    }
}
