//! Stable, provider-independent HTTP error responses.

use std::{borrow::Cow, time::Duration};

use axum::{
    Json,
    response::{IntoResponse, Response},
};
use http::{HeaderValue, StatusCode, header::RETRY_AFTER};
use serde::Serialize;

use crate::domain::{
    auth::AuthFailure,
    error::{Dependency, WaveformError},
    identity::RequestId,
};

const REQUEST_ID_HEADER: &str = "x-request-id";

/// Safe HTTP error with all transport metadata needed for one response.
#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    code: &'static str,
    message: Cow<'static, str>,
    hint: Option<&'static str>,
    provider: Option<&'static str>,
    reason: Option<&'static str>,
    provider_status: Option<u16>,
    request_id: RequestId,
    retry_after: Option<Duration>,
}

impl ApiError {
    /// Maps an application failure to the stable public contract.
    #[must_use]
    pub fn from_waveform(error: WaveformError, request_id: RequestId) -> Self {
        let status = match error {
            WaveformError::InvalidRequest | WaveformError::InvalidProviderOptions(_) => {
                StatusCode::BAD_REQUEST
            }
            WaveformError::Unauthenticated => StatusCode::UNAUTHORIZED,
            WaveformError::AuthenticationFailed(failure) => {
                if failure.is_forbidden() {
                    StatusCode::FORBIDDEN
                } else {
                    StatusCode::UNAUTHORIZED
                }
            }
            WaveformError::Forbidden | WaveformError::StorageAuthorizationRequired => {
                StatusCode::FORBIDDEN
            }
            WaveformError::PayloadTooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            WaveformError::Overloaded => StatusCode::TOO_MANY_REQUESTS,
            WaveformError::UnsupportedMediaType => StatusCode::UNSUPPORTED_MEDIA_TYPE,
            WaveformError::SourceNotFound => StatusCode::NOT_FOUND,
            WaveformError::IdempotencyKeyReused | WaveformError::RequestInProgress { .. } => {
                StatusCode::CONFLICT
            }
            WaveformError::ProvidersExhausted | WaveformError::ProviderFailed { .. } => {
                StatusCode::BAD_GATEWAY
            }
            WaveformError::DependencyContractUnavailable { .. }
            | WaveformError::DependencyUnavailable { .. } => StatusCode::SERVICE_UNAVAILABLE,
            WaveformError::DependencyTimeout { .. } => StatusCode::GATEWAY_TIMEOUT,
            WaveformError::Internal => StatusCode::INTERNAL_SERVER_ERROR,
        };
        let mut hint = None;
        let (message, provider, reason, provider_status) = match error {
            WaveformError::ProviderFailed { failure } => (
                Cow::Owned(format!(
                    "{} request failed: {} Automatic fallback is off; correct the request or choose a different provider.",
                    failure.provider,
                    failure.message()
                )),
                Some(failure.provider.as_str()),
                Some(failure.reason.unwrap_or(failure.kind.as_str())),
                failure.status,
            ),
            WaveformError::InvalidProviderOptions(message) => {
                (Cow::Borrowed(message), None, None, None)
            }
            WaveformError::AuthenticationFailed(failure) => {
                hint = Some(failure.hint());
                (
                    Cow::Borrowed(failure.message()),
                    None,
                    Some(failure.reason()),
                    None,
                )
            }
            WaveformError::StorageAuthorizationRequired => {
                hint = Some(STORAGE_HINT);
                (
                    Cow::Borrowed(message_for_code(error.code().as_str())),
                    None,
                    None,
                    None,
                )
            }
            WaveformError::DependencyContractUnavailable { dependency }
            | WaveformError::DependencyUnavailable { dependency }
            | WaveformError::DependencyTimeout { dependency } => (
                Cow::Owned(format!(
                    "{} ({})",
                    message_for_code(error.code().as_str()),
                    dependency_name(dependency)
                )),
                None,
                Some(dependency_reason(dependency)),
                None,
            ),
            _ => (
                Cow::Borrowed(message_for_code(error.code().as_str())),
                None,
                None,
                None,
            ),
        };
        let retry_after = error.retry_after().or_else(|| {
            (status == StatusCode::SERVICE_UNAVAILABLE).then_some(Duration::from_secs(5))
        });
        Self {
            status,
            code: error.code().as_str(),
            message,
            hint,
            provider,
            reason,
            provider_status,
            request_id,
            retry_after,
        }
    }

    /// Constructs a malformed-request response without exposing parser detail.
    #[must_use]
    pub const fn invalid_request(request_id: RequestId) -> Self {
        Self::new(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "The request is malformed or contains an invalid value.",
            request_id,
        )
    }

    /// Constructs a precise validation failure using static, secret-free text.
    #[must_use]
    pub const fn invalid_options(message: &'static str, request_id: RequestId) -> Self {
        Self::new(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            message,
            request_id,
        )
    }

    /// Constructs a route-not-found response.
    #[must_use]
    pub const fn not_found(request_id: RequestId) -> Self {
        Self::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "The requested Waveform route does not exist.",
            request_id,
        )
    }

    /// Constructs a method-not-allowed response.
    #[must_use]
    pub const fn method_not_allowed(request_id: RequestId) -> Self {
        Self::new(
            StatusCode::METHOD_NOT_ALLOWED,
            "method_not_allowed",
            "The HTTP method is not supported for this route.",
            request_id,
        )
    }

    /// Constructs an authentication failure with its exact reason and hint.
    #[must_use]
    pub fn authentication(failure: AuthFailure, request_id: RequestId) -> Self {
        Self::from_waveform(WaveformError::AuthenticationFailed(failure), request_id)
    }

    /// Refuses `?account=` on a speech route: speech always runs as the caller,
    /// and a custodian never speaks as the Silicon it looks after.
    #[must_use]
    pub fn speech_runs_as_yourself(request_id: RequestId) -> Self {
        let mut error = Self::new(
            StatusCode::BAD_REQUEST,
            "speech_runs_as_yourself",
            "Speech always runs as the account that calls Waveform, so `account` cannot be given here: a custodian manages a Silicon's history, settings, keys and Briefcase access, but never speaks as it.",
            request_id,
        );
        error.hint = Some(
            "Remove ?account= and call as the account itself (a Silicon signs in with `silicon-accounts login --app waveform -q | waveform login --slt-stdin`).",
        );
        error
    }

    /// Constructs a bounded-body or domain-limit response.
    #[must_use]
    pub const fn payload_too_large(request_id: RequestId) -> Self {
        Self::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "payload_too_large",
            "The request exceeds a synchronous service limit.",
            request_id,
        )
    }

    /// Constructs an admission-control response.
    #[must_use]
    pub const fn overloaded(request_id: RequestId) -> Self {
        Self::new(
            StatusCode::TOO_MANY_REQUESTS,
            "too_many_requests",
            "Waveform is at its concurrent request limit.",
            request_id,
        )
        .with_retry_after(Duration::from_secs(1))
    }

    /// Constructs a total workflow deadline response.
    #[must_use]
    pub const fn request_timeout(request_id: RequestId) -> Self {
        Self::new(
            StatusCode::GATEWAY_TIMEOUT,
            "request_timeout",
            "The synchronous Waveform operation exceeded its deadline.",
            request_id,
        )
    }

    /// Constructs the answer for a speech request this copy cannot finish before it stops. Its
    /// lease is released, so the same `Idempotency-Key` works on another copy at once.
    #[must_use]
    pub const fn stopping(request_id: RequestId) -> Self {
        Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "service_restarting",
            "Waveform is restarting and could not finish this request. Send it again with the same Idempotency-Key.",
            request_id,
        )
        .with_retry_after(Duration::from_secs(1))
    }

    /// Constructs a readiness response for an unavailable dependency contract.
    #[must_use]
    pub const fn not_ready(request_id: RequestId) -> Self {
        Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "not_ready",
            "Waveform is not ready to serve speech operations.",
            request_id,
        )
        .with_retry_after(Duration::from_secs(5))
    }

    /// Constructs a panic-safe internal response.
    #[must_use]
    pub const fn internal(request_id: RequestId) -> Self {
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "Waveform could not complete the request.",
            request_id,
        )
    }

    const fn new(
        status: StatusCode,
        code: &'static str,
        message: &'static str,
        request_id: RequestId,
    ) -> Self {
        Self {
            status,
            code,
            message: Cow::Borrowed(message),
            hint: None,
            provider: None,
            reason: None,
            provider_status: None,
            request_id,
            retry_after: None,
        }
    }

    const fn with_retry_after(mut self, retry_after: Duration) -> Self {
        self.retry_after = Some(retry_after);
        self
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = ErrorEnvelope {
            error: ErrorBody {
                code: self.code,
                message: self.message,
                hint: self.hint,
                request_id: self.request_id.to_string(),
                provider: self.provider,
                reason: self.reason,
                provider_status: self.provider_status,
            },
        };
        let mut response = (self.status, Json(body)).into_response();
        if let Ok(value) = HeaderValue::from_str(&self.request_id.to_string()) {
            response.headers_mut().insert(REQUEST_ID_HEADER, value);
        }
        if let Some(retry_after) = self.retry_after {
            let seconds = retry_after.as_secs().max(1).to_string();
            if let Ok(value) = HeaderValue::from_str(&seconds) {
                response.headers_mut().insert(RETRY_AFTER, value);
            }
        }
        response
    }
}

#[derive(Debug, Serialize)]
struct ErrorEnvelope {
    error: ErrorBody,
}

#[derive(Debug, Serialize)]
struct ErrorBody {
    code: &'static str,
    message: Cow<'static, str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    hint: Option<&'static str>,
    request_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    provider: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    provider_status: Option<u16>,
}

const STORAGE_HINT: &str = "The account gives it with `waveform storage approve` (or POST /api/v1/storage-authorizations with its own access token). Its first direct Waveform request also gives it, unless the account or its custodian revoked it.";

const fn dependency_name(dependency: Dependency) -> &'static str {
    match dependency {
        Dependency::VoiceProfiles => "voice profiles",
        Dependency::ProviderKeys => "saved provider keys",
        Dependency::Accounts => "Silicon Accounts",
        Dependency::Briefcase => "Briefcase",
        Dependency::AudioStore => "Waveform audio store",
        Dependency::IdempotencyStore => "Waveform database",
        Dependency::AudioNormalizer => "audio normalizer",
    }
}

const fn dependency_reason(dependency: Dependency) -> &'static str {
    match dependency {
        Dependency::VoiceProfiles => "voice_profiles",
        Dependency::ProviderKeys => "provider_keys",
        Dependency::Accounts => "accounts",
        Dependency::Briefcase => "briefcase",
        Dependency::AudioStore => "audio_store",
        Dependency::IdempotencyStore => "database",
        Dependency::AudioNormalizer => "audio_normalizer",
    }
}

fn message_for_code(code: &str) -> &'static str {
    match code {
        "invalid_request" => "The request is malformed or contains an invalid value.",
        "unauthenticated" => {
            "Sign in with Silicon Accounts (Authorization: Bearer) or send a valid proof (Authorization: Proof sap_…)."
        }
        "storage_authorization_required" => {
            "Waveform has no Briefcase access for this account, so it cannot read the source file."
        }
        "forbidden" => "The account is not permitted to perform this action.",
        "payload_too_large" => "The request exceeds a synchronous service limit.",
        "unsupported_media_type" => "The Briefcase source media type is not supported.",
        "source_not_found" => "The referenced Briefcase file was not found.",
        "idempotency_key_reused" => "The idempotency key is bound to a different request.",
        "request_in_progress" => "An equivalent request is already in progress.",
        "providers_exhausted" => "No configured speech provider returned a usable result.",
        "too_many_requests" => "Waveform is at its concurrent request limit.",
        "dependency_contract_unavailable" => "A required dependency contract is unavailable.",
        "dependency_unavailable" => "A required dependency is temporarily unavailable.",
        "dependency_timeout" => "A required dependency exceeded its deadline.",
        _ => "Waveform could not complete the request.",
    }
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn selected_provider_failure_explains_reason_and_retains_correlation()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::domain::provider::{ProviderError, ProviderFailureKind, ProviderName};
        let id = RequestId::new(Uuid::from_u128(43))?;
        let response = ApiError::from_waveform(
            WaveformError::ProviderFailed {
                failure: ProviderError {
                    provider: ProviderName::ElevenLabs,
                    kind: ProviderFailureKind::Authentication,
                    status: Some(401),
                    reason: Some("invalid_api_key"),
                },
            },
            id,
        )
        .into_response();
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
        let json: serde_json::Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 4096).await?)?;
        assert_eq!(json["error"]["code"], "provider_failed");
        assert_eq!(json["error"]["provider"], "elevenlabs");
        assert_eq!(json["error"]["reason"], "invalid_api_key");
        assert_eq!(json["error"]["provider_status"], 401);
        assert!(
            json["error"]["message"]
                .as_str()
                .is_some_and(|message| message.contains("different provider"))
        );
        Ok(())
    }
    use std::time::Duration;

    use axum::{body::to_bytes, response::IntoResponse as _};
    use http::{StatusCode, header::RETRY_AFTER};
    use uuid::Uuid;

    use super::ApiError;
    use crate::domain::{
        auth::AuthFailure,
        error::{Dependency, WaveformError},
        identity::RequestId,
    };

    #[tokio::test]
    async fn authentication_failures_carry_reason_message_and_hint()
    -> Result<(), Box<dyn std::error::Error>> {
        let id = RequestId::new(Uuid::from_u128(44))?;
        for (failure, status) in [
            (AuthFailure::SignInEnded, StatusCode::UNAUTHORIZED),
            (AuthFailure::ProofIssuerNotAllowed, StatusCode::FORBIDDEN),
        ] {
            let response = ApiError::authentication(failure, id).into_response();
            assert_eq!(response.status(), status);
            let json: serde_json::Value =
                serde_json::from_slice(&to_bytes(response.into_body(), 4096).await?)?;
            assert_eq!(json["error"]["reason"], failure.reason());
            assert_eq!(json["error"]["message"], failure.message());
            assert_eq!(json["error"]["hint"], failure.hint());
        }
        let response = ApiError::from_waveform(WaveformError::Overloaded, id).into_response();
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert!(response.headers().contains_key(RETRY_AFTER));
        let json: serde_json::Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 4096).await?)?;
        assert_eq!(json["error"]["code"], "too_many_requests");
        let response = ApiError::from_waveform(
            WaveformError::DependencyUnavailable {
                dependency: Dependency::Accounts,
            },
            id,
        )
        .into_response();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        let json: serde_json::Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 4096).await?)?;
        assert_eq!(json["error"]["reason"], "accounts");
        assert!(
            json["error"]["message"]
                .as_str()
                .is_some_and(|message| message.contains("Silicon Accounts"))
        );
        Ok(())
    }

    #[test]
    fn missing_briefcase_files_have_a_distinct_not_found_contract()
    -> Result<(), Box<dyn std::error::Error>> {
        let request_id = RequestId::new(Uuid::from_u128(43))?;
        let response =
            ApiError::from_waveform(WaveformError::SourceNotFound, request_id).into_response();

        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        Ok(())
    }

    #[tokio::test]
    async fn in_progress_errors_include_safe_body_and_retry_metadata()
    -> Result<(), Box<dyn std::error::Error>> {
        let request_id = RequestId::new(Uuid::from_u128(42))?;
        let response = ApiError::from_waveform(
            WaveformError::RequestInProgress {
                retry_after: Duration::from_secs(2),
            },
            request_id,
        )
        .into_response();

        assert_eq!(response.status(), StatusCode::CONFLICT);
        assert_eq!(
            response
                .headers()
                .get(RETRY_AFTER)
                .and_then(|value| value.to_str().ok()),
            Some("2")
        );
        let body = to_bytes(response.into_body(), 4_096).await?;
        let json: serde_json::Value = serde_json::from_slice(&body)?;
        assert_eq!(json["error"]["code"], "request_in_progress");
        assert_eq!(json["error"]["request_id"], request_id.to_string());
        Ok(())
    }
}
