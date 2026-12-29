//! Typed, validated runtime configuration loaded from environment variables.

use std::{
    collections::{BTreeMap, BTreeSet},
    env, fmt,
    net::SocketAddr,
    num::{NonZeroU32, NonZeroUsize},
    path::PathBuf,
    str::FromStr,
    time::Duration,
};

use secrecy::{ExposeSecret, SecretString};
use thiserror::Error;
use url::Url;

use crate::{
    endpoints,
    infrastructure::providers::{
        GEMINI_RETIRED_TTS_MODELS, GEMINI_STT_MODEL, GEMINI_TTS_MODEL, OPENAI_RETIRED_TTS_MODELS,
        OPENAI_TTS_MODEL,
    },
};

const MAX_TEXT_CHARS: usize = 4_096;
const MAX_MEDIA_BYTES: usize = 25 * 1_024 * 1_024;
const MAX_SECRET_CHARS: usize = 16_384;
const ORCHESTRATION_HEADROOM: Duration = Duration::from_secs(30);

/// Fully validated process configuration.
#[derive(Clone, Debug)]
pub struct Settings {
    /// Deployment environment and its safety policy.
    pub environment: RuntimeEnvironment,
    /// Public HTTP server controls.
    pub server: ServerSettings,
    /// PostgreSQL pool controls.
    pub database: DatabaseSettings,
    /// Silicon Accounts integration settings.
    pub accounts: AccountsSettings,
    /// Product secret storage.
    pub control: ControlSettings,
    /// Waveform's own public origin and development switches.
    pub public: PublicSettings,
    /// Silicon Briefcase integration settings.
    pub briefcase: BriefcaseSettings,
    /// Speech-provider settings.
    pub providers: ProviderSettings,
    /// Audio normalization settings.
    pub audio: AudioSettings,
    /// Shared idempotency-record lifecycle settings.
    pub idempotency: IdempotencySettings,
    /// Synchronous input and media limits.
    pub limits: LimitSettings,
    /// Structured logging settings.
    pub logging: LogSettings,
    /// Variables of earlier releases (IAM, Honeycomb, Space Station) that are still set but no
    /// longer read.
    pub obsolete_variables: Vec<&'static str>,
}

/// Deployment environment.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RuntimeEnvironment {
    /// Local developer process.
    Development,
    /// Automated test process.
    Test,
    /// Deployed production process.
    Production,
}

/// HTTP listener and admission-control settings.
#[derive(Clone, Debug)]
pub struct ServerSettings {
    /// Address on which the API listens.
    pub bind_addr: SocketAddr,
    /// Maximum accepted JSON body size.
    pub json_body_limit: usize,
    /// Total deadline for a text-to-speech request.
    pub tts_deadline: Duration,
    /// Total deadline for a speech-to-text request.
    pub stt_deadline: Duration,
    /// Maximum requests admitted concurrently by one process.
    pub max_in_flight: NonZeroUsize,
    /// Time from the stop signal to the end of the process, everything included.
    pub shutdown_timeout: Duration,
    /// How long after the stop signal new requests are still taken, while `/readyz` already says
    /// 503 and the load balancer moves on to other copies.
    pub shutdown_delay: Duration,
    /// Whether this copy does timed work: mailing reports, the account check, deleting expired
    /// rows, closing old API versions.
    pub timed_work: bool,
}

/// PostgreSQL pool and statement settings.
#[derive(Clone, Debug)]
pub struct DatabaseSettings {
    /// Secret-bearing PostgreSQL connection URL.
    pub url: SecretString,
    /// Maximum open connections per process.
    pub max_connections: NonZeroU32,
    /// Minimum idle connections per process.
    pub min_connections: u32,
    /// Pool acquisition deadline.
    pub acquire_timeout: Duration,
    /// Per-statement database deadline.
    pub statement_timeout: Duration,
}

/// Silicon Accounts integration settings.
#[derive(Clone, Debug)]
pub struct AccountsSettings {
    /// Silicon Accounts' backend, which Waveform calls. It says itself who issues its tokens;
    /// that is never guessed from this address.
    pub api_url: Url,
    /// Waveform's app id: the `aud` of accepted access tokens.
    pub app_id: String,
    /// Waveform's app secret (server only).
    pub app_secret: SecretString,
    /// `whsec_…` secret that signs Accounts webhook deliveries.
    pub webhook_secret: Option<SecretString>,
    /// The previous webhook secret, accepted during a rotation.
    pub previous_webhook_secret: Option<SecretString>,
    /// Deadline for one call to Silicon Accounts.
    pub timeout: Duration,
    /// Apps allowed to call Waveform with proofs, per scope.
    pub proof_issuers: ProofIssuers,
}

/// Proof scopes Waveform honours.
pub const PROOF_SCOPES: [&str; 2] = ["waveform.tts", "waveform.stt"];

/// Per-scope allow-list of apps that may call Waveform with a User verification proof.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ProofIssuers(BTreeMap<String, BTreeSet<String>>);

impl ProofIssuers {
    /// Parses `scope=app,app;scope=app` (whitespace ignored). Empty allows no app.
    ///
    /// # Errors
    ///
    /// Returns a reason when a scope is not one Waveform honours or an app id is malformed.
    pub fn parse(value: &str) -> Result<Self, String> {
        let mut map: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for entry in value
            .split(';')
            .map(str::trim)
            .filter(|entry| !entry.is_empty())
        {
            let (scope, apps) = entry
                .split_once('=')
                .ok_or_else(|| format!("`{entry}` must look like scope=app[,app]"))?;
            let scope = scope.trim();
            if !PROOF_SCOPES.contains(&scope) {
                return Err(format!(
                    "`{scope}` is not a scope Waveform honours (use waveform.tts or waveform.stt)"
                ));
            }
            let allowed = map.entry(scope.to_owned()).or_default();
            for app in apps.split(',').map(str::trim).filter(|app| !app.is_empty()) {
                app.parse::<crate::domain::identity::ApplicationId>()
                    .map_err(|_| format!("`{app}` is not a valid app id"))?;
                allowed.insert(app.to_owned());
            }
        }
        Ok(Self(map))
    }

    /// True when `app_id` may call with `scope`.
    #[must_use]
    pub fn allows(&self, scope: &str, app_id: &str) -> bool {
        self.0.get(scope).is_some_and(|apps| apps.contains(app_id))
    }

    /// True when no app is allowed for any scope.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.values().all(BTreeSet::is_empty)
    }
}

/// Secrets for product storage.
#[derive(Clone, Debug)]
pub struct ControlSettings {
    /// Independent 32-byte key encoded as 64 lowercase hexadecimal characters.
    pub encryption_key: Option<SecretString>,
}

/// Waveform's own public origin and development switches.
#[derive(Clone, Debug)]
pub struct PublicSettings {
    /// Absolute origin clients reach Waveform at (held audio URLs are built from it).
    pub base_url: Url,
    /// Development and CI only: replace every paid provider with the prerecorded fixtures.
    pub speech_fixtures: bool,
    /// Tests only: how long a prerecorded answer takes.
    pub speech_fixtures_delay: Duration,
}

/// Silicon Briefcase access and download settings.
#[derive(Clone, Debug)]
pub struct BriefcaseSettings {
    /// Briefcase API base URL.
    pub base_url: Url,
    /// Exact allowed origin for permanent Briefcase URLs.
    pub permanent_origin: Url,
    /// Briefcase's app id: the receiving app of Waveform's User verification proofs.
    pub app_id: String,
    /// Waveform's folder in each account's Briefcase drive (drive-relative path).
    pub app_folder: String,
    /// Deadline for one Briefcase API request.
    pub timeout: Duration,
    /// Deadline for a bounded source-media download.
    pub download_timeout: Duration,
    /// Hard byte limit applied while downloading source media.
    pub max_download_bytes: usize,
}

/// Provider chain configuration.
#[derive(Clone, Debug)]
pub struct ProviderSettings {
    /// Google Gemini configuration.
    pub gemini: GeminiSettings,
    /// `ElevenLabs` configuration.
    pub elevenlabs: ElevenLabsSettings,
    /// `OpenAI` configuration.
    pub openai: OpenAiSettings,
    /// Deepgram configuration.
    pub deepgram: DeepgramSettings,
    /// Whether every documented fallback provider must be configured.
    pub require_full_chain: bool,
}

/// Google Gemini speech settings.
#[derive(Clone, Debug)]
pub struct GeminiSettings {
    /// Optional Gemini API key; absence disables this adapter.
    pub api_key: Option<SecretString>,
    /// Gemini API base URL.
    pub base_url: Url,
    /// Gemini text-to-speech model identifier.
    pub tts_model: String,
    /// Gemini speech-to-text model identifier.
    pub stt_model: String,
    /// Gemini prebuilt text-to-speech voice.
    pub tts_voice: String,
    /// Deadline for one Gemini text-to-speech attempt.
    pub tts_timeout: Duration,
    /// Deadline for the complete Gemini upload, poll, and transcription attempt.
    pub stt_timeout: Duration,
    /// Maximum simultaneous Gemini attempts.
    pub max_concurrency: NonZeroUsize,
}

/// `ElevenLabs` text-to-speech settings.
#[derive(Clone, Debug)]
pub struct ElevenLabsSettings {
    /// Optional `ElevenLabs` API key; absence disables this adapter.
    pub api_key: Option<SecretString>,
    /// `ElevenLabs` API base URL.
    pub base_url: Url,
    /// `ElevenLabs` text-to-speech model identifier.
    pub model: String,
    /// `ElevenLabs` voice identifier.
    pub voice_id: String,
    /// Whether `ElevenLabs` request-history logging is permitted.
    pub enable_logging: bool,
    /// Deadline for one `ElevenLabs` attempt.
    pub timeout: Duration,
    /// Maximum simultaneous `ElevenLabs` attempts.
    pub max_concurrency: NonZeroUsize,
}

/// `OpenAI` speech settings.
#[derive(Clone, Debug)]
pub struct OpenAiSettings {
    /// Optional `OpenAI` API key; absence disables this adapter.
    pub api_key: Option<SecretString>,
    /// `OpenAI` API base URL.
    pub base_url: Url,
    /// `OpenAI` text-to-speech model identifier.
    pub tts_model: String,
    /// `OpenAI` speech-to-text model identifier.
    pub stt_model: String,
    /// `OpenAI` text-to-speech voice.
    pub voice: String,
    /// Deadline for one `OpenAI` text-to-speech attempt.
    pub tts_timeout: Duration,
    /// Deadline for one `OpenAI` speech-to-text attempt.
    pub stt_timeout: Duration,
    /// Maximum simultaneous `OpenAI` attempts.
    pub max_concurrency: NonZeroUsize,
}

/// Deepgram speech-to-text settings.
#[derive(Clone, Debug)]
pub struct DeepgramSettings {
    /// Optional Deepgram API key; absence disables this adapter.
    pub api_key: Option<SecretString>,
    /// Deepgram API base URL.
    pub base_url: Url,
    /// Deepgram speech-to-text model identifier.
    pub stt_model: String,
    /// Whether requests opt out of the Deepgram Model Improvement Program.
    pub mip_opt_out: bool,
    /// Deadline for one Deepgram attempt.
    pub timeout: Duration,
    /// Maximum simultaneous Deepgram attempts.
    pub max_concurrency: NonZeroUsize,
}

/// `FFmpeg` audio-normalization controls.
#[derive(Clone, Debug)]
pub struct AudioSettings {
    /// `FFmpeg` executable path. Production requires an absolute path.
    pub ffmpeg_path: PathBuf,
    /// Deadline for one audio normalization operation.
    pub timeout: Duration,
    /// Maximum provider artifact size accepted before normalization.
    pub max_input_bytes: usize,
    /// Maximum normalized output size.
    pub max_output_bytes: usize,
    /// Constant MP3 output bitrate in kilobits per second.
    pub bitrate_kbps: u16,
    /// `FFmpeg` processes of one copy at the same time.
    pub max_processes: usize,
}

/// PostgreSQL-backed idempotency lifecycle settings.
#[derive(Clone, Debug)]
pub struct IdempotencySettings {
    /// Secret key for HMAC request digests; it must remain stable for retention.
    pub digest_key: SecretString,
    /// Lifetime of terminal success records.
    pub ttl: Duration,
    /// Maximum live ownership lease for one request.
    pub lease: Duration,
    /// Suggested delay before a caller retries an in-progress request.
    pub retry_after: Duration,
    /// Interval between expired-record cleanup passes.
    pub cleanup_interval: Duration,
    /// Maximum records deleted in one cleanup pass.
    pub cleanup_batch: NonZeroU32,
}

/// Synchronous public request limits.
#[derive(Clone, Debug)]
pub struct LimitSettings {
    /// Maximum Unicode scalar values accepted by text-to-speech.
    pub max_text_chars: usize,
    /// Maximum source-media size accepted by speech-to-text.
    pub max_media_bytes: usize,
    /// Source media one copy holds in memory at the same time; more requests wait.
    pub max_loaded_media_bytes: usize,
}

/// Process tracing settings.
#[derive(Clone, Debug)]
pub struct LogSettings {
    /// Tracing filter directive.
    pub filter: String,
    /// Whether events are emitted as newline-delimited JSON.
    pub json: bool,
}

impl DatabaseSettings {
    /// Only the database's settings, for `waveform-api migrate`: it needs no other secret.
    ///
    /// # Errors
    ///
    /// Returns [`SettingsError`] for missing, malformed, or unsafe values.
    pub fn from_env() -> Result<Self, SettingsError> {
        let source = &ProcessEnvironment;
        let environment = parse_or(source, "WAVEFORM_ENVIRONMENT", "development")?;
        load_database(source, environment, &Defaults::SINGLE)
    }
}

/// Defaults that differ between one copy among several and the single server of today.
struct Defaults {
    max_connections: u32,
    shutdown_timeout: u64,
    shutdown_delay: u64,
}

impl Defaults {
    /// `waveform-api serve`. The time to stop covers the longest transcription but its last
    /// seconds, and stays below the 600 seconds after which a pod is killed.
    const POD: Self = Self {
        max_connections: 5,
        shutdown_timeout: 580,
        shutdown_delay: 5,
    };
    /// The command without arguments, as the current server starts it.
    const SINGLE: Self = Self {
        max_connections: 16,
        shutdown_timeout: 30,
        shutdown_delay: 0,
    };
}

/// Configuration loading or validation failure.
#[derive(Debug, Error, Eq, PartialEq)]
pub enum SettingsError {
    /// A required variable is absent or empty.
    #[error("required environment variable {0} is missing")]
    Missing(&'static str),
    /// A variable is not valid Unicode.
    #[error("environment variable {0} is not valid Unicode")]
    NonUnicode(&'static str),
    /// A variable cannot be parsed or violates a safety policy.
    #[error("invalid environment variable {name}: {reason}")]
    Invalid {
        /// Environment variable name.
        name: &'static str,
        /// Redacted reason that never contains the supplied value.
        reason: String,
    },
}

impl Settings {
    /// Loads and validates settings from the current process environment.
    ///
    /// # Errors
    ///
    /// Returns a redacted error when a setting is absent, malformed, mutually
    /// inconsistent, or unsafe for the selected deployment environment.
    pub fn from_env() -> Result<Self, SettingsError> {
        Self::from_source(&ProcessEnvironment)
    }

    /// Like [`Self::from_env`], with the defaults of one copy among several (`waveform-api serve`).
    ///
    /// # Errors
    ///
    /// The same as [`Self::from_env`].
    pub fn from_env_for_pod() -> Result<Self, SettingsError> {
        Self::from_source_with(&ProcessEnvironment, &Defaults::POD)
    }

    fn from_source(source: &impl EnvironmentSource) -> Result<Self, SettingsError> {
        Self::from_source_with(source, &Defaults::SINGLE)
    }

    fn from_source_with(
        source: &impl EnvironmentSource,
        defaults: &Defaults,
    ) -> Result<Self, SettingsError> {
        let environment = parse_or(source, "WAVEFORM_ENVIRONMENT", "development")?;
        reject_renamed_variables(source)?;
        let limits = load_limits(source)?;
        let server = load_server(source, &limits, defaults)?;
        let database = load_database(source, environment, defaults)?;
        let accounts = load_accounts(source, environment)?;
        let control = ControlSettings {
            encryption_key: optional_secret(source, "WAVEFORM_ENCRYPTION_KEY", 64, 64)?,
        };
        if environment == RuntimeEnvironment::Production {
            if control.encryption_key.is_none() {
                return Err(SettingsError::Missing("WAVEFORM_ENCRYPTION_KEY"));
            }
            if accounts.webhook_secret.is_none() {
                return Err(SettingsError::Missing("WAVEFORM_ACCOUNTS_WEBHOOK_SECRET"));
            }
        }
        let public = load_public(source, environment, &server)?;
        let briefcase = load_briefcase(source, environment, &accounts.app_id, &limits)?;
        let providers = load_providers(source)?;
        let audio = load_audio(source)?;
        let idempotency = load_idempotency(source)?;
        let logging = load_logging(source)?;
        validate_idempotency_lease(&idempotency, &server)?;
        validate_workflow_deadlines(
            &server, &database, &accounts, &briefcase, &providers, &audio,
        )?;
        let obsolete_variables = obsolete_variables(source)?;

        let settings = Self {
            environment,
            server,
            database,
            accounts,
            control,
            public,
            briefcase,
            providers,
            audio,
            idempotency,
            limits,
            logging,
            obsolete_variables,
        };
        validate_environment_safety(&settings)?;
        Ok(settings)
    }
}

/// IAM- and Honeycomb-era variables that are no longer read. Their presence is
/// reported once at boot so operators can delete them.
const OBSOLETE_VARIABLES: [&str; 19] = [
    "WAVEFORM_IAM_BASE_URL",
    "WAVEFORM_IAM_APP_ID",
    "WAVEFORM_IAM_APP_SECRET",
    "WAVEFORM_IAM_TOKEN_INTROSPECTION_PATH",
    "WAVEFORM_IAM_OBO_VERIFY_PATH",
    "WAVEFORM_IAM_AUDIENCE",
    "WAVEFORM_IAM_TTS_ACTION",
    "WAVEFORM_IAM_STT_ACTION",
    "WAVEFORM_IAM_TIMEOUT_SECONDS",
    "WAVEFORM_WEBHOOK_SIGNING_SECRET",
    "WAVEFORM_WEBHOOK_KEY_VERSION",
    "WAVEFORM_WEBHOOK_PUBLIC_URL",
    "WAVEFORM_HONEYCOMB_SERVICE_TOKEN",
    "SILICON_IAM_CLIENT_AUTO_UPDATE",
    "WAVEFORM_BRIEFCASE_CDN_ORIGIN",
    // Waveform records no telemetry; these configured the Space Station recorder it removed.
    "WAVEFORM_TELEMETRY",
    "WAVEFORM_TELEMETRY_KEY",
    "SPACE_STATION_HOME",
    "SPACE_STATION_URL",
];

fn obsolete_variables(source: &impl EnvironmentSource) -> Result<Vec<&'static str>, SettingsError> {
    let mut present = Vec::new();
    for name in OBSOLETE_VARIABLES {
        if optional(source, name)?.is_some() {
            present.push(name);
        }
    }
    Ok(present)
}

/// A renamed variable whose old meaning would silently change behaviour is refused.
fn reject_renamed_variables(source: &impl EnvironmentSource) -> Result<(), SettingsError> {
    if optional(source, "WAVEFORM_BRIEFCASE_AUDIENCE")?.is_some() {
        return Err(invalid(
            "WAVEFORM_BRIEFCASE_AUDIENCE",
            "was renamed to WAVEFORM_BRIEFCASE_APP_ID (Briefcase's app id, the receiving app of Waveform's proofs); move the value there and delete this variable",
        ));
    }
    Ok(())
}

fn load_accounts(
    source: &impl EnvironmentSource,
    environment: RuntimeEnvironment,
) -> Result<AccountsSettings, SettingsError> {
    let api_url = accounts_origin(
        "SILICON_ACCOUNTS_BACKEND_URL",
        &value_or(
            source,
            "SILICON_ACCOUNTS_BACKEND_URL",
            endpoints::ACCOUNTS_BACKEND,
        )?,
        environment,
    )?;
    let app_id = bounded_string(
        "WAVEFORM_APP_ID",
        value_or(source, "WAVEFORM_APP_ID", "waveform")?,
        1,
        80,
    )?;
    app_id
        .parse::<crate::domain::identity::ApplicationId>()
        .map_err(|_| invalid("WAVEFORM_APP_ID", "must be a bare app id such as waveform"))?;
    let webhook_secret = load_webhook_secret(source, "WAVEFORM_ACCOUNTS_WEBHOOK_SECRET")?;
    let previous_webhook_secret =
        load_webhook_secret(source, "WAVEFORM_ACCOUNTS_WEBHOOK_SECRET_PREVIOUS")?;
    if previous_webhook_secret.is_some() && webhook_secret.is_none() {
        return Err(invalid(
            "WAVEFORM_ACCOUNTS_WEBHOOK_SECRET_PREVIOUS",
            "needs WAVEFORM_ACCOUNTS_WEBHOOK_SECRET (the current secret) to be set too",
        ));
    }
    let proof_issuers = ProofIssuers::parse(&value_or(source, "WAVEFORM_PROOF_ISSUERS", "")?)
        .map_err(|reason| invalid("WAVEFORM_PROOF_ISSUERS", reason))?;
    Ok(AccountsSettings {
        api_url,
        app_id,
        app_secret: secret_required(source, "WAVEFORM_APP_SECRET", 1, MAX_SECRET_CHARS)?,
        webhook_secret,
        previous_webhook_secret,
        timeout: duration_seconds(source, "WAVEFORM_ACCOUNTS_TIMEOUT_SECONDS", 5, 1, 60)?,
        proof_issuers,
    })
}

fn load_webhook_secret(
    source: &impl EnvironmentSource,
    name: &'static str,
) -> Result<Option<SecretString>, SettingsError> {
    let secret = optional_secret(source, name, 7, 512)?;
    if secret
        .as_ref()
        .is_some_and(|value| !value.expose_secret().starts_with("whsec_"))
    {
        return Err(invalid(
            name,
            "must be the whsec_… secret Silicon Accounts generated for Waveform's webhook",
        ));
    }
    Ok(secret)
}

/// An Accounts origin: http(s), a host, no credentials, query or fragment.
/// Plain http is allowed only for loopback hosts, and never in production.
fn accounts_origin(
    name: &'static str,
    value: &str,
    environment: RuntimeEnvironment,
) -> Result<Url, SettingsError> {
    let url = Url::parse(value).map_err(|_| invalid(name, "must be a valid absolute URL"))?;
    validate_http_url(name, &url)?;
    if !matches!(url.path(), "" | "/") {
        return Err(invalid(
            name,
            format!(
                "must be an origin such as {}, without a path",
                endpoints::ACCOUNTS_BACKEND
            ),
        ));
    }
    if url.scheme() == "http"
        && (environment == RuntimeEnvironment::Production
            || !crate::domain::media::is_loopback_host(&url))
    {
        return Err(invalid(
            name,
            "must use https (plain http is allowed only for a loopback host outside production)",
        ));
    }
    Ok(url)
}

fn load_public(
    source: &impl EnvironmentSource,
    environment: RuntimeEnvironment,
    server: &ServerSettings,
) -> Result<PublicSettings, SettingsError> {
    let default = if environment == RuntimeEnvironment::Production {
        endpoints::WAVEFORM_BACKEND.to_owned()
    } else {
        format!("http://127.0.0.1:{}", server.bind_addr.port())
    };
    let base_url = address_or(
        source,
        environment,
        "SILICON_WAVEFORM_BACKEND_URL",
        &default,
    )?;
    let speech_fixtures = parse_or(source, "WAVEFORM_SPEECH_FIXTURES", "false")?;
    if environment == RuntimeEnvironment::Production && speech_fixtures {
        return Err(invalid(
            "WAVEFORM_SPEECH_FIXTURES",
            "must not be enabled in production: it replaces every paid speech provider with prerecorded fixtures",
        ));
    }
    let speech_fixtures_delay =
        duration_seconds(source, "WAVEFORM_SPEECH_FIXTURES_DELAY_SECONDS", 0, 0, 600)?;
    if !speech_fixtures && !speech_fixtures_delay.is_zero() {
        return Err(invalid(
            "WAVEFORM_SPEECH_FIXTURES_DELAY_SECONDS",
            "is for tests with WAVEFORM_SPEECH_FIXTURES only",
        ));
    }
    Ok(PublicSettings {
        base_url,
        speech_fixtures,
        speech_fixtures_delay,
    })
}

fn load_briefcase(
    source: &impl EnvironmentSource,
    environment: RuntimeEnvironment,
    waveform_app_id: &str,
    limits: &LimitSettings,
) -> Result<BriefcaseSettings, SettingsError> {
    let base_url = address_or(
        source,
        environment,
        "SILICON_BRIEFCASE_BACKEND_URL",
        if environment == RuntimeEnvironment::Production {
            endpoints::BRIEFCASE_BACKEND
        } else {
            "http://127.0.0.1:8082"
        },
    )?;
    let app_id = bounded_string(
        "WAVEFORM_BRIEFCASE_APP_ID",
        value_or(source, "WAVEFORM_BRIEFCASE_APP_ID", "briefcase")?,
        1,
        80,
    )?;
    if app_id == waveform_app_id {
        return Err(invalid(
            "WAVEFORM_BRIEFCASE_APP_ID",
            "is now Briefcase's app id (the app Waveform's proofs are for), not Waveform's own; set it to briefcase or delete it",
        ));
    }
    app_id
        .parse::<crate::domain::identity::ApplicationId>()
        .map_err(|_| {
            invalid(
                "WAVEFORM_BRIEFCASE_APP_ID",
                "must be a bare app id such as briefcase",
            )
        })?;
    let app_folder = bounded_string(
        "WAVEFORM_BRIEFCASE_APP_FOLDER",
        value_or(source, "WAVEFORM_BRIEFCASE_APP_FOLDER", "apps/waveform")?,
        1,
        255,
    )?;
    if app_folder.starts_with('/')
        || app_folder.ends_with('/')
        || app_folder
            .split('/')
            .any(|segment| segment.is_empty() || matches!(segment, "." | ".."))
    {
        return Err(invalid(
            "WAVEFORM_BRIEFCASE_APP_FOLDER",
            "must be a drive-relative folder path such as apps/waveform",
        ));
    }
    let settings = BriefcaseSettings {
        permanent_origin: origin_or(
            source,
            environment,
            "SILICON_BRIEFCASE_URL",
            if environment == RuntimeEnvironment::Production {
                endpoints::BRIEFCASE_PAGES
            } else {
                "https://127.0.0.1:8082"
            },
        )?,
        base_url,
        app_id,
        app_folder,
        timeout: duration_seconds(source, "WAVEFORM_BRIEFCASE_TIMEOUT_SECONDS", 10, 1, 120)?,
        download_timeout: duration_seconds(
            source,
            "WAVEFORM_BRIEFCASE_DOWNLOAD_TIMEOUT_SECONDS",
            30,
            1,
            300,
        )?,
        max_download_bytes: usize_in_range(
            source,
            "WAVEFORM_BRIEFCASE_MAX_DOWNLOAD_BYTES",
            MAX_MEDIA_BYTES,
            1_024,
            MAX_MEDIA_BYTES,
        )?,
    };
    if settings.max_download_bytes < limits.max_media_bytes {
        return Err(invalid(
            "WAVEFORM_BRIEFCASE_MAX_DOWNLOAD_BYTES",
            "must be at least WAVEFORM_MAX_MEDIA_BYTES",
        ));
    }
    Ok(settings)
}

fn load_limits(source: &impl EnvironmentSource) -> Result<LimitSettings, SettingsError> {
    Ok(LimitSettings {
        max_text_chars: usize_in_range(
            source,
            "WAVEFORM_MAX_TEXT_CHARS",
            MAX_TEXT_CHARS,
            1,
            MAX_TEXT_CHARS,
        )?,
        max_media_bytes: usize_in_range(
            source,
            "WAVEFORM_MAX_MEDIA_BYTES",
            MAX_MEDIA_BYTES,
            1_024,
            MAX_MEDIA_BYTES,
        )?,
        max_loaded_media_bytes: usize_in_range(
            source,
            "WAVEFORM_MAX_LOADED_MEDIA_BYTES",
            crate::application::service::DEFAULT_MEDIA_MEMORY_BYTES,
            MAX_MEDIA_BYTES,
            1 << 40,
        )?,
    })
}

fn load_server(
    source: &impl EnvironmentSource,
    limits: &LimitSettings,
    defaults: &Defaults,
) -> Result<ServerSettings, SettingsError> {
    let settings = ServerSettings {
        bind_addr: parse_or(source, "WAVEFORM_BIND_ADDR", "127.0.0.1:8080")?,
        json_body_limit: usize_in_range(
            source,
            "WAVEFORM_JSON_BODY_LIMIT_BYTES",
            327_680,
            1_024,
            1_048_576,
        )?,
        tts_deadline: duration_seconds(source, "WAVEFORM_TTS_DEADLINE_SECONDS", 300, 1, 900)?,
        stt_deadline: duration_seconds(source, "WAVEFORM_STT_DEADLINE_SECONDS", 600, 1, 900)?,
        max_in_flight: nonzero_usize(source, "WAVEFORM_MAX_IN_FLIGHT", 256, 10_000)?,
        timed_work: parse_or(source, "WAVEFORM_TIMED_WORK", "true")?,
        shutdown_timeout: duration_seconds(
            source,
            "WAVEFORM_SHUTDOWN_TIMEOUT_SECONDS",
            defaults.shutdown_timeout,
            1,
            900,
        )?,
        shutdown_delay: duration_seconds(
            source,
            "WAVEFORM_SHUTDOWN_DELAY_SECONDS",
            defaults.shutdown_delay,
            0,
            60,
        )?,
    };
    if settings.shutdown_delay >= settings.shutdown_timeout {
        return Err(invalid(
            "WAVEFORM_SHUTDOWN_DELAY_SECONDS",
            "must be shorter than WAVEFORM_SHUTDOWN_TIMEOUT_SECONDS",
        ));
    }
    if settings.bind_addr.port() == 0 {
        return Err(invalid(
            "WAVEFORM_BIND_ADDR",
            "port must be greater than zero",
        ));
    }

    let minimum_json_bytes = limits
        .max_text_chars
        .saturating_mul(12)
        .saturating_add(1_024);
    if settings.json_body_limit < minimum_json_bytes {
        return Err(invalid(
            "WAVEFORM_JSON_BODY_LIMIT_BYTES",
            "must accommodate the configured text limit",
        ));
    }
    Ok(settings)
}

fn load_database(
    source: &impl EnvironmentSource,
    environment: RuntimeEnvironment,
    defaults: &Defaults,
) -> Result<DatabaseSettings, SettingsError> {
    let max_connections = nonzero_u32(
        source,
        "WAVEFORM_DATABASE_MAX_CONNECTIONS",
        defaults.max_connections,
        256,
    )?;
    let settings = DatabaseSettings {
        url: secret_required(source, "WAVEFORM_DATABASE_URL", 1, MAX_SECRET_CHARS)?,
        max_connections,
        min_connections: u32_in_range(
            source,
            "WAVEFORM_DATABASE_MIN_CONNECTIONS",
            1,
            0,
            max_connections.get().saturating_sub(1),
        )?,
        acquire_timeout: duration_seconds(
            source,
            "WAVEFORM_DATABASE_ACQUIRE_TIMEOUT_SECONDS",
            3,
            1,
            60,
        )?,
        statement_timeout: duration_seconds(
            source,
            "WAVEFORM_DATABASE_STATEMENT_TIMEOUT_SECONDS",
            10,
            1,
            300,
        )?,
    };
    validate_database_url(environment, &settings.url)?;
    Ok(settings)
}

impl FromStr for RuntimeEnvironment {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "development" | "dev" => Ok(Self::Development),
            "test" => Ok(Self::Test),
            "production" | "prod" => Ok(Self::Production),
            _ => Err("must be development, test, or production"),
        }
    }
}

fn load_providers(source: &impl EnvironmentSource) -> Result<ProviderSettings, SettingsError> {
    Ok(ProviderSettings {
        gemini: load_gemini(source)?,
        elevenlabs: load_elevenlabs(source)?,
        openai: load_openai(source)?,
        deepgram: load_deepgram(source)?,
        require_full_chain: parse_or(source, "WAVEFORM_REQUIRE_FULL_PROVIDER_CHAIN", "false")?,
    })
}

fn load_gemini(source: &impl EnvironmentSource) -> Result<GeminiSettings, SettingsError> {
    let tts_model = bounded_value_or(
        source,
        "WAVEFORM_GEMINI_TTS_MODEL",
        GEMINI_TTS_MODEL,
        1,
        256,
    )?;
    if GEMINI_RETIRED_TTS_MODELS.contains(&tts_model.as_str()) {
        return Err(invalid(
            "WAVEFORM_GEMINI_TTS_MODEL",
            format!("Waveform no longer speaks with this model; use {GEMINI_TTS_MODEL}"),
        ));
    }
    Ok(GeminiSettings {
        api_key: optional_secret(source, "WAVEFORM_GEMINI_API_KEY", 1, MAX_SECRET_CHARS)?,
        base_url: http_url_or(
            source,
            "WAVEFORM_GEMINI_BASE_URL",
            "https://generativelanguage.googleapis.com/v1beta",
        )?,
        tts_model,
        stt_model: bounded_value_or(
            source,
            "WAVEFORM_GEMINI_STT_MODEL",
            GEMINI_STT_MODEL,
            1,
            256,
        )?,
        tts_voice: bounded_value_or(source, "WAVEFORM_GEMINI_TTS_VOICE", "Algieba", 1, 128)?,
        tts_timeout: duration_seconds(source, "WAVEFORM_GEMINI_TTS_TIMEOUT_SECONDS", 45, 1, 120)?,
        stt_timeout: duration_seconds(source, "WAVEFORM_GEMINI_STT_TIMEOUT_SECONDS", 180, 1, 300)?,
        max_concurrency: nonzero_usize(source, "WAVEFORM_GEMINI_MAX_CONCURRENCY", 16, 1_024)?,
    })
}

fn load_elevenlabs(source: &impl EnvironmentSource) -> Result<ElevenLabsSettings, SettingsError> {
    Ok(ElevenLabsSettings {
        api_key: optional_secret(source, "WAVEFORM_ELEVENLABS_API_KEY", 1, MAX_SECRET_CHARS)?,
        base_url: http_url_or(
            source,
            "WAVEFORM_ELEVENLABS_BASE_URL",
            "https://api.elevenlabs.io/v1",
        )?,
        model: bounded_value_or(
            source,
            "WAVEFORM_ELEVENLABS_MODEL",
            "eleven_multilingual_v2",
            1,
            256,
        )?,
        voice_id: bounded_value_or(
            source,
            "WAVEFORM_ELEVENLABS_VOICE_ID",
            "gOupLcAkjEnguROwi4oS",
            1,
            256,
        )?,
        enable_logging: parse_or(source, "WAVEFORM_ELEVENLABS_ENABLE_LOGGING", "false")?,
        timeout: duration_seconds(source, "WAVEFORM_ELEVENLABS_TIMEOUT_SECONDS", 45, 1, 120)?,
        max_concurrency: nonzero_usize(source, "WAVEFORM_ELEVENLABS_MAX_CONCURRENCY", 16, 1_024)?,
    })
}

fn load_openai(source: &impl EnvironmentSource) -> Result<OpenAiSettings, SettingsError> {
    let tts_model = bounded_value_or(
        source,
        "WAVEFORM_OPENAI_TTS_MODEL",
        OPENAI_TTS_MODEL,
        1,
        256,
    )?;
    if OPENAI_RETIRED_TTS_MODELS.contains(&tts_model.as_str()) {
        return Err(invalid(
            "WAVEFORM_OPENAI_TTS_MODEL",
            format!("Waveform no longer speaks with this model; use {OPENAI_TTS_MODEL}"),
        ));
    }
    Ok(OpenAiSettings {
        api_key: optional_secret(source, "WAVEFORM_OPENAI_API_KEY", 1, MAX_SECRET_CHARS)?,
        base_url: http_url_or(
            source,
            "WAVEFORM_OPENAI_BASE_URL",
            "https://api.openai.com/v1",
        )?,
        tts_model,
        stt_model: bounded_value_or(
            source,
            "WAVEFORM_OPENAI_STT_MODEL",
            "gpt-transcribe",
            1,
            256,
        )?,
        voice: bounded_value_or(source, "WAVEFORM_OPENAI_TTS_VOICE", "cedar", 1, 128)?,
        tts_timeout: duration_seconds(source, "WAVEFORM_OPENAI_TTS_TIMEOUT_SECONDS", 45, 1, 120)?,
        stt_timeout: duration_seconds(source, "WAVEFORM_OPENAI_STT_TIMEOUT_SECONDS", 120, 1, 300)?,
        max_concurrency: nonzero_usize(source, "WAVEFORM_OPENAI_MAX_CONCURRENCY", 16, 1_024)?,
    })
}

fn load_deepgram(source: &impl EnvironmentSource) -> Result<DeepgramSettings, SettingsError> {
    Ok(DeepgramSettings {
        api_key: optional_secret(source, "WAVEFORM_DEEPGRAM_API_KEY", 1, MAX_SECRET_CHARS)?,
        base_url: http_url_or(
            source,
            "WAVEFORM_DEEPGRAM_BASE_URL",
            "https://api.deepgram.com/v1",
        )?,
        stt_model: bounded_value_or(source, "WAVEFORM_DEEPGRAM_STT_MODEL", "nova-3", 1, 256)?,
        mip_opt_out: parse_or(source, "WAVEFORM_DEEPGRAM_MIP_OPT_OUT", "true")?,
        timeout: duration_seconds(source, "WAVEFORM_DEEPGRAM_TIMEOUT_SECONDS", 120, 1, 120)?,
        max_concurrency: nonzero_usize(source, "WAVEFORM_DEEPGRAM_MAX_CONCURRENCY", 16, 1_024)?,
    })
}

fn load_audio(source: &impl EnvironmentSource) -> Result<AudioSettings, SettingsError> {
    let settings = AudioSettings {
        ffmpeg_path: PathBuf::from(value_or(source, "WAVEFORM_FFMPEG_PATH", "ffmpeg")?),
        timeout: duration_seconds(source, "WAVEFORM_AUDIO_TIMEOUT_SECONDS", 30, 1, 300)?,
        max_input_bytes: usize_in_range(
            source,
            "WAVEFORM_AUDIO_MAX_INPUT_BYTES",
            MAX_MEDIA_BYTES,
            1_024,
            MAX_MEDIA_BYTES,
        )?,
        max_output_bytes: usize_in_range(
            source,
            "WAVEFORM_AUDIO_MAX_OUTPUT_BYTES",
            MAX_MEDIA_BYTES,
            1_024,
            MAX_MEDIA_BYTES,
        )?,
        bitrate_kbps: u16_in_range(source, "WAVEFORM_AUDIO_BITRATE_KBPS", 128, 32, 320)?,
        max_processes: usize_in_range(
            source,
            "WAVEFORM_AUDIO_MAX_PROCESSES",
            crate::infrastructure::audio::DEFAULT_MAX_PROCESSES,
            1,
            1_024,
        )?,
    };
    if settings.ffmpeg_path.as_os_str().is_empty() {
        return Err(invalid("WAVEFORM_FFMPEG_PATH", "must not be empty"));
    }
    Ok(settings)
}

fn load_idempotency(source: &impl EnvironmentSource) -> Result<IdempotencySettings, SettingsError> {
    let digest_key = secret_required(source, "WAVEFORM_IDEMPOTENCY_DIGEST_KEY", 32, 1_024)?;
    if !(32..=1_024).contains(&digest_key.expose_secret().len()) {
        return Err(invalid(
            "WAVEFORM_IDEMPOTENCY_DIGEST_KEY",
            "must encode to between 32 and 1024 bytes",
        ));
    }
    let settings = IdempotencySettings {
        digest_key,
        ttl: duration_seconds(
            source,
            "WAVEFORM_IDEMPOTENCY_TTL_SECONDS",
            86_400,
            86_400,
            604_800,
        )?,
        lease: duration_seconds(source, "WAVEFORM_IDEMPOTENCY_LEASE_SECONDS", 600, 10, 3_600)?,
        retry_after: duration_seconds(
            source,
            "WAVEFORM_IDEMPOTENCY_RETRY_AFTER_SECONDS",
            2,
            1,
            300,
        )?,
        cleanup_interval: duration_seconds(
            source,
            "WAVEFORM_IDEMPOTENCY_CLEANUP_INTERVAL_SECONDS",
            300,
            10,
            86_400,
        )?,
        cleanup_batch: nonzero_u32(source, "WAVEFORM_IDEMPOTENCY_CLEANUP_BATCH", 1_000, 100_000)?,
    };
    if settings.retry_after >= settings.lease {
        return Err(invalid(
            "WAVEFORM_IDEMPOTENCY_RETRY_AFTER_SECONDS",
            "must be shorter than the ownership lease",
        ));
    }
    if settings.lease >= settings.ttl {
        return Err(invalid(
            "WAVEFORM_IDEMPOTENCY_LEASE_SECONDS",
            "must be shorter than the terminal record lifetime",
        ));
    }
    Ok(settings)
}

fn validate_idempotency_lease(
    idempotency: &IdempotencySettings,
    server: &ServerSettings,
) -> Result<(), SettingsError> {
    let longest_request = server.tts_deadline.max(server.stt_deadline);
    if idempotency.lease < longest_request {
        return Err(invalid(
            "WAVEFORM_IDEMPOTENCY_LEASE_SECONDS",
            "must cover the longest public request deadline",
        ));
    }
    Ok(())
}

fn load_logging(source: &impl EnvironmentSource) -> Result<LogSettings, SettingsError> {
    Ok(LogSettings {
        filter: bounded_string(
            "WAVEFORM_LOG_FILTER",
            value_or(
                source,
                "WAVEFORM_LOG_FILTER",
                "silicon_waveform=info,tower_http=info",
            )?,
            1,
            2_048,
        )?,
        json: parse_or(source, "WAVEFORM_LOG_JSON", "false")?,
    })
}

fn validate_workflow_deadlines(
    server: &ServerSettings,
    database: &DatabaseSettings,
    accounts: &AccountsSettings,
    briefcase: &BriefcaseSettings,
    providers: &ProviderSettings,
    audio: &AudioSettings,
) -> Result<(), SettingsError> {
    let tts_attempt_budget = providers
        .gemini
        .tts_timeout
        .saturating_add(providers.elevenlabs.timeout)
        .saturating_add(providers.openai.tts_timeout)
        .saturating_add(audio.timeout.saturating_mul(3))
        .saturating_add(accounts.timeout.saturating_mul(3))
        .saturating_add(briefcase.timeout)
        .saturating_add(database.statement_timeout.saturating_mul(2))
        .saturating_add(ORCHESTRATION_HEADROOM);
    if server.tts_deadline < tts_attempt_budget {
        return Err(invalid(
            "WAVEFORM_TTS_DEADLINE_SECONDS",
            "must cover provider, codec, Silicon Accounts, Briefcase, storage, and orchestration budgets",
        ));
    }

    let stt_attempt_budget = providers
        .gemini
        .stt_timeout
        .saturating_add(providers.openai.stt_timeout)
        .saturating_add(providers.deepgram.timeout)
        .saturating_add(accounts.timeout.saturating_mul(3))
        .saturating_add(briefcase.timeout)
        .saturating_add(briefcase.download_timeout)
        .saturating_add(database.statement_timeout.saturating_mul(2))
        .saturating_add(ORCHESTRATION_HEADROOM);
    if server.stt_deadline < stt_attempt_budget {
        return Err(invalid(
            "WAVEFORM_STT_DEADLINE_SECONDS",
            "must cover provider, Silicon Accounts, Briefcase, storage, and orchestration budgets",
        ));
    }
    Ok(())
}

fn validate_environment_safety(settings: &Settings) -> Result<(), SettingsError> {
    if settings.providers.require_full_chain {
        validate_full_provider_chain(&settings.providers)?;
    }

    if settings.environment != RuntimeEnvironment::Production {
        return Ok(());
    }

    if !settings.providers.require_full_chain {
        return Err(invalid(
            "WAVEFORM_REQUIRE_FULL_PROVIDER_CHAIN",
            "must be true in production",
        ));
    }
    if !settings.logging.json {
        return Err(invalid("WAVEFORM_LOG_JSON", "must be true in production"));
    }
    if !settings.audio.ffmpeg_path.is_absolute() {
        return Err(invalid(
            "WAVEFORM_FFMPEG_PATH",
            "must be an absolute path in production",
        ));
    }
    if settings.accounts.app_secret.expose_secret().chars().count() < 32 {
        return Err(invalid(
            "WAVEFORM_APP_SECRET",
            "must contain at least 32 characters in production",
        ));
    }

    for (name, url) in [
        (
            "WAVEFORM_GEMINI_BASE_URL",
            &settings.providers.gemini.base_url,
        ),
        (
            "WAVEFORM_ELEVENLABS_BASE_URL",
            &settings.providers.elevenlabs.base_url,
        ),
        (
            "WAVEFORM_OPENAI_BASE_URL",
            &settings.providers.openai.base_url,
        ),
        (
            "WAVEFORM_DEEPGRAM_BASE_URL",
            &settings.providers.deepgram.base_url,
        ),
    ] {
        if url.scheme() != "https" {
            return Err(invalid(name, "must use https in production"));
        }
    }
    Ok(())
}

fn validate_full_provider_chain(providers: &ProviderSettings) -> Result<(), SettingsError> {
    for (name, configured) in [
        (
            "WAVEFORM_GEMINI_API_KEY",
            providers.gemini.api_key.is_some(),
        ),
        (
            "WAVEFORM_ELEVENLABS_API_KEY",
            providers.elevenlabs.api_key.is_some(),
        ),
        (
            "WAVEFORM_OPENAI_API_KEY",
            providers.openai.api_key.is_some(),
        ),
        (
            "WAVEFORM_DEEPGRAM_API_KEY",
            providers.deepgram.api_key.is_some(),
        ),
    ] {
        if !configured {
            return Err(SettingsError::Missing(name));
        }
    }
    Ok(())
}

fn validate_database_url(
    environment: RuntimeEnvironment,
    value: &SecretString,
) -> Result<(), SettingsError> {
    let url = Url::parse(value.expose_secret()).map_err(|_| {
        invalid(
            "WAVEFORM_DATABASE_URL",
            "must be a valid PostgreSQL connection URL",
        )
    })?;
    if !matches!(url.scheme(), "postgres" | "postgresql") || url.host_str().is_none() {
        return Err(invalid(
            "WAVEFORM_DATABASE_URL",
            "must use postgres:// or postgresql:// and include a host",
        ));
    }
    if environment == RuntimeEnvironment::Production {
        let ssl_mode = url
            .query_pairs()
            .find_map(|(key, value)| (key == "sslmode").then_some(value.into_owned()));
        if ssl_mode.as_deref() != Some("verify-full") {
            return Err(invalid(
                "WAVEFORM_DATABASE_URL",
                "must set sslmode=verify-full in production",
            ));
        }
    }
    Ok(())
}

fn http_url_or(
    source: &impl EnvironmentSource,
    name: &'static str,
    default: &str,
) -> Result<Url, SettingsError> {
    let value = value_or(source, name, default)?;
    let url = Url::parse(&value).map_err(|_| invalid(name, "must be a valid absolute URL"))?;
    validate_http_url(name, &url)?;
    Ok(url)
}

/// The address of an app, https only in production.
fn address_or(
    source: &impl EnvironmentSource,
    environment: RuntimeEnvironment,
    name: &'static str,
    default: &str,
) -> Result<Url, SettingsError> {
    let url = http_url_or(source, name, default)?;
    if environment == RuntimeEnvironment::Production && url.scheme() != "https" {
        return Err(invalid(name, "must use https in production"));
    }
    Ok(url)
}

fn origin_or(
    source: &impl EnvironmentSource,
    environment: RuntimeEnvironment,
    name: &'static str,
    default: &str,
) -> Result<Url, SettingsError> {
    let url = address_or(source, environment, name, default)?;
    if !matches!(url.path(), "" | "/") {
        return Err(invalid(name, "must be an origin without a non-root path"));
    }
    Ok(url)
}

fn validate_http_url(name: &'static str, url: &Url) -> Result<(), SettingsError> {
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(invalid(name, "must use http or https and include a host"));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(invalid(name, "must not contain embedded credentials"));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(invalid(name, "must not contain a query or fragment"));
    }
    Ok(())
}

fn bounded_value_or(
    source: &impl EnvironmentSource,
    name: &'static str,
    default: &str,
    minimum: usize,
    maximum: usize,
) -> Result<String, SettingsError> {
    bounded_string(name, value_or(source, name, default)?, minimum, maximum)
}

fn bounded_string(
    name: &'static str,
    value: String,
    minimum: usize,
    maximum: usize,
) -> Result<String, SettingsError> {
    let length = value.chars().count();
    if !(minimum..=maximum).contains(&length) || value.chars().any(char::is_control) {
        return Err(invalid(
            name,
            format!("must contain between {minimum} and {maximum} non-control characters"),
        ));
    }
    Ok(value)
}

fn secret_required(
    source: &impl EnvironmentSource,
    name: &'static str,
    minimum: usize,
    maximum: usize,
) -> Result<SecretString, SettingsError> {
    let value = required(source, name)?;
    validate_secret_length(name, &value, minimum, maximum)?;
    Ok(SecretString::from(value))
}

fn optional_secret(
    source: &impl EnvironmentSource,
    name: &'static str,
    minimum: usize,
    maximum: usize,
) -> Result<Option<SecretString>, SettingsError> {
    optional(source, name)?
        .map(|value| {
            validate_secret_length(name, &value, minimum, maximum)?;
            Ok(SecretString::from(value))
        })
        .transpose()
}

fn validate_secret_length(
    name: &'static str,
    value: &str,
    minimum: usize,
    maximum: usize,
) -> Result<(), SettingsError> {
    let length = value.chars().count();
    if !(minimum..=maximum).contains(&length) {
        return Err(invalid(
            name,
            format!("must contain between {minimum} and {maximum} characters"),
        ));
    }
    Ok(())
}

fn duration_seconds(
    source: &impl EnvironmentSource,
    name: &'static str,
    default: u64,
    minimum: u64,
    maximum: u64,
) -> Result<Duration, SettingsError> {
    Ok(Duration::from_secs(u64_in_range(
        source, name, default, minimum, maximum,
    )?))
}

fn nonzero_usize(
    source: &impl EnvironmentSource,
    name: &'static str,
    default: usize,
    maximum: usize,
) -> Result<NonZeroUsize, SettingsError> {
    NonZeroUsize::new(usize_in_range(source, name, default, 1, maximum)?)
        .ok_or_else(|| invalid(name, "must be greater than zero"))
}

fn nonzero_u32(
    source: &impl EnvironmentSource,
    name: &'static str,
    default: u32,
    maximum: u32,
) -> Result<NonZeroU32, SettingsError> {
    NonZeroU32::new(u32_in_range(source, name, default, 1, maximum)?)
        .ok_or_else(|| invalid(name, "must be greater than zero"))
}

fn usize_in_range(
    source: &impl EnvironmentSource,
    name: &'static str,
    default: usize,
    minimum: usize,
    maximum: usize,
) -> Result<usize, SettingsError> {
    let value = parse_or(source, name, &default.to_string())?;
    validate_range(name, value, minimum, maximum)
}

fn u64_in_range(
    source: &impl EnvironmentSource,
    name: &'static str,
    default: u64,
    minimum: u64,
    maximum: u64,
) -> Result<u64, SettingsError> {
    let value = parse_or(source, name, &default.to_string())?;
    validate_range(name, value, minimum, maximum)
}

fn u32_in_range(
    source: &impl EnvironmentSource,
    name: &'static str,
    default: u32,
    minimum: u32,
    maximum: u32,
) -> Result<u32, SettingsError> {
    let value = parse_or(source, name, &default.to_string())?;
    validate_range(name, value, minimum, maximum)
}

fn u16_in_range(
    source: &impl EnvironmentSource,
    name: &'static str,
    default: u16,
    minimum: u16,
    maximum: u16,
) -> Result<u16, SettingsError> {
    let value = parse_or(source, name, &default.to_string())?;
    validate_range(name, value, minimum, maximum)
}

fn validate_range<T>(
    name: &'static str,
    value: T,
    minimum: T,
    maximum: T,
) -> Result<T, SettingsError>
where
    T: Copy + fmt::Display + PartialOrd,
{
    if value < minimum || value > maximum {
        return Err(invalid(
            name,
            format!("must be between {minimum} and {maximum}"),
        ));
    }
    Ok(value)
}

fn parse_or<T>(
    source: &impl EnvironmentSource,
    name: &'static str,
    default: &str,
) -> Result<T, SettingsError>
where
    T: FromStr,
    T::Err: fmt::Display,
{
    let value = value_or(source, name, default)?;
    value
        .parse::<T>()
        .map_err(|error| invalid(name, error.to_string()))
}

fn required(source: &impl EnvironmentSource, name: &'static str) -> Result<String, SettingsError> {
    optional(source, name)?.ok_or(SettingsError::Missing(name))
}

fn value_or(
    source: &impl EnvironmentSource,
    name: &'static str,
    default: &str,
) -> Result<String, SettingsError> {
    Ok(optional(source, name)?.unwrap_or_else(|| default.to_owned()))
}

fn optional(
    source: &impl EnvironmentSource,
    name: &'static str,
) -> Result<Option<String>, SettingsError> {
    Ok(source
        .read(name)?
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty()))
}

fn invalid(name: &'static str, reason: impl Into<String>) -> SettingsError {
    SettingsError::Invalid {
        name,
        reason: reason.into(),
    }
}

trait EnvironmentSource {
    fn read(&self, name: &'static str) -> Result<Option<String>, SettingsError>;
}

struct ProcessEnvironment;

impl EnvironmentSource for ProcessEnvironment {
    fn read(&self, name: &'static str) -> Result<Option<String>, SettingsError> {
        match env::var(name) {
            Ok(value) => Ok(Some(value)),
            Err(env::VarError::NotPresent) => Ok(None),
            Err(env::VarError::NotUnicode(_)) => Err(SettingsError::NonUnicode(name)),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, time::Duration};

    use secrecy::ExposeSecret as _;

    use super::{EnvironmentSource, RuntimeEnvironment, Settings, SettingsError};

    #[derive(Default)]
    struct TestEnvironment(BTreeMap<&'static str, String>);

    impl TestEnvironment {
        fn valid() -> Self {
            Self(BTreeMap::from([
                (
                    "WAVEFORM_DATABASE_URL",
                    "postgres://waveform:password@localhost/waveform".to_owned(),
                ),
                (
                    "WAVEFORM_APP_SECRET",
                    "a-distinctive-secret-that-must-be-redacted".to_owned(),
                ),
                (
                    "WAVEFORM_IDEMPOTENCY_DIGEST_KEY",
                    "a-distinctive-digest-key-that-must-be-redacted".to_owned(),
                ),
            ]))
        }

        fn set(&mut self, name: &'static str, value: impl Into<String>) {
            self.0.insert(name, value.into());
        }
    }

    impl EnvironmentSource for TestEnvironment {
        fn read(&self, name: &'static str) -> Result<Option<String>, SettingsError> {
            Ok(self.0.get(name).cloned())
        }
    }

    #[test]
    fn defaults_form_a_bounded_development_configuration() -> Result<(), SettingsError> {
        let settings = Settings::from_source(&TestEnvironment::valid())?;

        assert_eq!(settings.environment, RuntimeEnvironment::Development);
        assert_eq!(settings.accounts.app_id, "waveform");
        assert_eq!(
            settings.accounts.api_url.as_str(),
            "https://backend.accounts.teamofsilicons.com/"
        );
        assert!(settings.accounts.proof_issuers.is_empty());
        assert!(settings.accounts.webhook_secret.is_none());
        assert_eq!(settings.briefcase.app_id, "briefcase");
        assert_eq!(settings.briefcase.app_folder, "apps/waveform");
        assert_eq!(settings.public.base_url.as_str(), "http://127.0.0.1:8080/");
        assert!(!settings.public.speech_fixtures);
        assert_eq!(settings.limits.max_text_chars, 4_096);
        assert_eq!(settings.limits.max_media_bytes, 25 * 1_024 * 1_024);
        assert_eq!(settings.idempotency.ttl, Duration::from_hours(24));
        assert_eq!(settings.server.json_body_limit, 327_680);
        assert_eq!(settings.providers.gemini.max_concurrency.get(), 16);
        assert!(!settings.providers.elevenlabs.enable_logging);
        assert!(settings.providers.deepgram.mip_opt_out);
        assert_eq!(settings.audio.max_input_bytes, 25 * 1_024 * 1_024);
        assert_eq!(settings.briefcase.permanent_origin.scheme(), "https");
        assert!(!settings.providers.require_full_chain);
        assert!(settings.obsolete_variables.is_empty());
        Ok(())
    }

    #[test]
    fn local_stack_accounts_urls_and_proof_issuers_are_parsed() -> Result<(), SettingsError> {
        let mut environment = TestEnvironment::valid();
        environment.set("SILICON_ACCOUNTS_BACKEND_URL", "http://127.0.0.1:9589/");
        environment.set(
            "WAVEFORM_PROOF_ISSUERS",
            " waveform.tts=interface ; waveform.stt=interface, dm ",
        );
        environment.set(
            "WAVEFORM_ACCOUNTS_WEBHOOK_SECRET",
            "whsec_local-test-secret",
        );
        let settings = Settings::from_source(&environment)?;

        assert_eq!(settings.accounts.api_url.as_str(), "http://127.0.0.1:9589/");
        assert!(
            settings
                .accounts
                .proof_issuers
                .allows("waveform.tts", "interface")
        );
        assert!(settings.accounts.proof_issuers.allows("waveform.stt", "dm"));
        assert!(!settings.accounts.proof_issuers.allows("waveform.tts", "dm"));
        Ok(())
    }

    #[test]
    fn every_address_has_its_own_setting() -> Result<(), SettingsError> {
        let mut environment = TestEnvironment::valid();
        environment.set("SILICON_WAVEFORM_BACKEND_URL", "https://backend.example");
        environment.set("SILICON_ACCOUNTS_BACKEND_URL", "https://accounts.example");
        environment.set("SILICON_BRIEFCASE_BACKEND_URL", "https://files.example");
        environment.set("SILICON_BRIEFCASE_URL", "https://links.example");
        let settings = Settings::from_source(&environment)?;
        assert_eq!(
            settings.public.base_url.as_str(),
            "https://backend.example/"
        );
        assert_eq!(
            settings.accounts.api_url.as_str(),
            "https://accounts.example/"
        );
        assert_eq!(
            settings.briefcase.base_url.as_str(),
            "https://files.example/"
        );
        assert_eq!(
            settings.briefcase.permanent_origin.as_str(),
            "https://links.example/"
        );
        environment.set("SILICON_BRIEFCASE_URL", "https://links.example/files");
        assert!(matches!(
            Settings::from_source(&environment),
            Err(SettingsError::Invalid { name, .. }) if name == "SILICON_BRIEFCASE_URL"
        ));
        Ok(())
    }

    #[test]
    fn accounts_settings_refuse_unsafe_or_ambiguous_values() {
        for (name, value, expected) in [
            (
                "SILICON_ACCOUNTS_BACKEND_URL",
                "http://accounts.example.test",
                "SILICON_ACCOUNTS_BACKEND_URL",
            ),
            (
                "SILICON_ACCOUNTS_BACKEND_URL",
                "https://accounts.example.test/v1",
                "SILICON_ACCOUNTS_BACKEND_URL",
            ),
            (
                "SILICON_ACCOUNTS_BACKEND_URL",
                "ftp://127.0.0.1",
                "SILICON_ACCOUNTS_BACKEND_URL",
            ),
            (
                "WAVEFORM_PROOF_ISSUERS",
                "waveform.admin=interface",
                "WAVEFORM_PROOF_ISSUERS",
            ),
            (
                "WAVEFORM_PROOF_ISSUERS",
                "waveform.tts",
                "WAVEFORM_PROOF_ISSUERS",
            ),
            (
                "WAVEFORM_ACCOUNTS_WEBHOOK_SECRET",
                "not-a-whsec",
                "WAVEFORM_ACCOUNTS_WEBHOOK_SECRET",
            ),
            (
                "WAVEFORM_BRIEFCASE_APP_ID",
                "waveform",
                "WAVEFORM_BRIEFCASE_APP_ID",
            ),
            (
                "WAVEFORM_BRIEFCASE_AUDIENCE",
                "briefcase",
                "WAVEFORM_BRIEFCASE_AUDIENCE",
            ),
            (
                "WAVEFORM_BRIEFCASE_APP_FOLDER",
                "/apps/waveform",
                "WAVEFORM_BRIEFCASE_APP_FOLDER",
            ),
            ("WAVEFORM_APP_ID", "Waveform", "WAVEFORM_APP_ID"),
        ] {
            let mut environment = TestEnvironment::valid();
            environment.set(name, value);
            assert!(
                matches!(Settings::from_source(&environment), Err(SettingsError::Invalid { name, .. }) if name == expected),
                "{name}={value}"
            );
        }
        let mut environment = TestEnvironment::valid();
        environment.0.remove("WAVEFORM_APP_SECRET");
        assert_eq!(
            Settings::from_source(&environment).err(),
            Some(SettingsError::Missing("WAVEFORM_APP_SECRET"))
        );
    }

    #[test]
    fn obsolete_iam_variables_are_reported_not_read() -> Result<(), SettingsError> {
        let mut environment = TestEnvironment::valid();
        environment.set("WAVEFORM_IAM_APP_SECRET", "old-secret");
        environment.set("WAVEFORM_HONEYCOMB_SERVICE_TOKEN", "old-token");
        environment.set("WAVEFORM_TELEMETRY_KEY", "old-key");
        let settings = Settings::from_source(&environment)?;
        assert_eq!(
            settings.obsolete_variables,
            vec![
                "WAVEFORM_IAM_APP_SECRET",
                "WAVEFORM_HONEYCOMB_SERVICE_TOKEN",
                "WAVEFORM_TELEMETRY_KEY"
            ]
        );
        Ok(())
    }

    #[test]
    fn production_requires_webhook_secret_https_and_no_fixtures() -> Result<(), SettingsError> {
        let production = || {
            let mut environment = TestEnvironment::valid();
            environment.set("WAVEFORM_ENVIRONMENT", "production");
            environment.set(
                "WAVEFORM_DATABASE_URL",
                "postgres://waveform:password@db.internal/waveform?sslmode=verify-full",
            );
            environment.set("WAVEFORM_ENCRYPTION_KEY", "19".repeat(32));
            environment.set("WAVEFORM_REQUIRE_FULL_PROVIDER_CHAIN", "true");
            environment.set("WAVEFORM_LOG_JSON", "true");
            environment.set("WAVEFORM_FFMPEG_PATH", "/usr/bin/ffmpeg");
            for name in [
                "WAVEFORM_GEMINI_API_KEY",
                "WAVEFORM_ELEVENLABS_API_KEY",
                "WAVEFORM_OPENAI_API_KEY",
                "WAVEFORM_DEEPGRAM_API_KEY",
            ] {
                environment.set(name, "provider-test-key");
            }
            environment.set(
                "WAVEFORM_APP_SECRET",
                "sa_app_waveform_a-long-production-secret-value",
            );
            environment
        };
        assert_eq!(
            Settings::from_source(&production()).err(),
            Some(SettingsError::Missing("WAVEFORM_ACCOUNTS_WEBHOOK_SECRET"))
        );
        let mut environment = production();
        environment.set("WAVEFORM_ACCOUNTS_WEBHOOK_SECRET", "whsec_production");
        assert!(Settings::from_source(&environment)?.server.timed_work);
        // As in a pod: Amazon's certificates from a file. And as in a practice copy: no timed work.
        let address = "postgres://waveform:password@db.internal/waveform?sslmode=verify-full&sslrootcert=/certificates/rds.pem";
        environment.set("WAVEFORM_DATABASE_URL", address);
        environment.set("WAVEFORM_TIMED_WORK", "false");
        let settings = Settings::from_source(&environment)?;
        assert!(!settings.server.timed_work);
        let options = settings
            .database
            .url
            .expose_secret()
            .parse::<sqlx::postgres::PgConnectOptions>()
            .unwrap_or_else(|error| panic!("sqlx reads the address: {error}"));
        assert!(format!("{options:?}").contains("/certificates/rds.pem"));
        assert_eq!(
            settings.public.base_url.as_str(),
            "https://backend.waveform.teamofsilicons.com/"
        );
        assert_eq!(
            settings.briefcase.base_url.as_str(),
            "https://backend.briefcase.teamofsilicons.com/"
        );
        assert_eq!(
            settings.briefcase.permanent_origin.as_str(),
            "https://briefcase.teamofsilicons.com/"
        );
        for (name, value) in [
            ("SILICON_WAVEFORM_BACKEND_URL", "http://waveform.example"),
            ("SILICON_BRIEFCASE_BACKEND_URL", "http://briefcase.example"),
            ("SILICON_BRIEFCASE_URL", "http://briefcase.example"),
            ("SILICON_ACCOUNTS_BACKEND_URL", "http://localhost:9589"),
        ] {
            let mut environment = production();
            environment.set("WAVEFORM_ACCOUNTS_WEBHOOK_SECRET", "whsec_production");
            environment.set(name, value);
            assert!(
                matches!(Settings::from_source(&environment), Err(SettingsError::Invalid { name: named, .. }) if named == name),
                "{name}={value}"
            );
        }
        environment.set("WAVEFORM_SPEECH_FIXTURES", "true");
        assert!(matches!(
            Settings::from_source(&environment),
            Err(SettingsError::Invalid {
                name: "WAVEFORM_SPEECH_FIXTURES",
                ..
            })
        ));
        let mut environment = production();
        environment.set("WAVEFORM_ACCOUNTS_WEBHOOK_SECRET", "whsec_production");
        environment.set("SILICON_ACCOUNTS_BACKEND_URL", "http://localhost:9590");
        assert!(matches!(
            Settings::from_source(&environment),
            Err(SettingsError::Invalid {
                name: "SILICON_ACCOUNTS_BACKEND_URL",
                ..
            })
        ));
        Ok(())
    }

    #[test]
    fn debug_output_redacts_secret_values() -> Result<(), SettingsError> {
        let settings = Settings::from_source(&TestEnvironment::valid())?;
        let debug = format!("{settings:?}");

        assert!(!debug.contains("a-distinctive-secret-that-must-be-redacted"));
        assert!(!debug.contains("a-distinctive-digest-key-that-must-be-redacted"));
        assert!(!debug.contains("postgres://waveform:password"));
        Ok(())
    }

    #[test]
    fn deadline_must_exceed_complete_provider_budget() {
        let mut environment = TestEnvironment::valid();
        environment.set("WAVEFORM_TTS_DEADLINE_SECONDS", "60");

        assert!(matches!(
            Settings::from_source(&environment),
            Err(SettingsError::Invalid {
                name: "WAVEFORM_TTS_DEADLINE_SECONDS",
                ..
            })
        ));
    }

    #[test]
    fn media_limit_cannot_exceed_synchronous_contract_cap() {
        let mut environment = TestEnvironment::valid();
        environment.set(
            "WAVEFORM_MAX_MEDIA_BYTES",
            (25 * 1_024 * 1_024 + 1).to_string(),
        );

        assert!(matches!(
            Settings::from_source(&environment),
            Err(SettingsError::Invalid {
                name: "WAVEFORM_MAX_MEDIA_BYTES",
                ..
            })
        ));
    }

    #[test]
    fn json_limit_covers_escaped_non_bmp_text() {
        let mut environment = TestEnvironment::valid();
        environment.set(
            "WAVEFORM_JSON_BODY_LIMIT_BYTES",
            (4_096 * 12 + 1_023).to_string(),
        );

        assert!(matches!(
            Settings::from_source(&environment),
            Err(SettingsError::Invalid {
                name: "WAVEFORM_JSON_BODY_LIMIT_BYTES",
                ..
            })
        ));
    }

    #[test]
    fn idempotency_lease_covers_the_longest_public_deadline() {
        let mut environment = TestEnvironment::valid();
        environment.set("WAVEFORM_IDEMPOTENCY_LEASE_SECONDS", "599");

        assert!(matches!(
            Settings::from_source(&environment),
            Err(SettingsError::Invalid {
                name: "WAVEFORM_IDEMPOTENCY_LEASE_SECONDS",
                ..
            })
        ));
    }

    #[test]
    fn idempotency_ttl_preserves_the_public_day_minimum() {
        let mut environment = TestEnvironment::valid();
        environment.set("WAVEFORM_IDEMPOTENCY_TTL_SECONDS", "86399");

        assert!(matches!(
            Settings::from_source(&environment),
            Err(SettingsError::Invalid {
                name: "WAVEFORM_IDEMPOTENCY_TTL_SECONDS",
                ..
            })
        ));
    }

    #[test]
    fn idempotency_digest_key_uses_the_domain_byte_bound() {
        let mut environment = TestEnvironment::valid();
        environment.set("WAVEFORM_IDEMPOTENCY_DIGEST_KEY", "é".repeat(1_024));

        assert!(matches!(
            Settings::from_source(&environment),
            Err(SettingsError::Invalid {
                name: "WAVEFORM_IDEMPOTENCY_DIGEST_KEY",
                ..
            })
        ));
    }

    #[test]
    fn a_speech_model_with_the_old_request_form_is_refused() -> Result<(), SettingsError> {
        let mut environment = TestEnvironment::valid();
        let settings = Settings::from_source(&environment)?;
        assert_eq!(
            settings.providers.gemini.tts_model,
            "gemini-3.8-flash-lite-tts"
        );
        assert_eq!(settings.providers.gemini.stt_model, "gemini-3.5-transcribe");

        environment.set("WAVEFORM_GEMINI_TTS_MODEL", "gemini-3.8-flash-tts");
        assert_eq!(
            Settings::from_source(&environment)?
                .providers
                .gemini
                .tts_model,
            "gemini-3.8-flash-tts"
        );

        environment.set("WAVEFORM_GEMINI_TTS_MODEL", "gemini-3.1-flash-tts-preview");
        let refused = Settings::from_source(&environment)
            .err()
            .map(|error| error.to_string());
        assert_eq!(
            refused.as_deref(),
            Some(
                "invalid environment variable WAVEFORM_GEMINI_TTS_MODEL: Waveform no longer speaks with this model; use gemini-3.8-flash-lite-tts"
            )
        );

        let mut environment = TestEnvironment::valid();
        let openai = Settings::from_source(&environment)?.providers.openai;
        assert_eq!(openai.tts_model, "gpt-realtime-2.1-mini");
        assert_eq!(openai.stt_model, "gpt-transcribe");
        for retired in ["tts-1", "tts-1-hd", "gpt-4o-mini-tts"] {
            environment.set("WAVEFORM_OPENAI_TTS_MODEL", retired);
            let refused = Settings::from_source(&environment)
                .err()
                .map(|error| error.to_string());
            assert_eq!(
                refused.as_deref(),
                Some(
                    "invalid environment variable WAVEFORM_OPENAI_TTS_MODEL: Waveform no longer speaks with this model; use gpt-realtime-2.1-mini"
                )
            );
        }
        Ok(())
    }

    #[test]
    fn full_chain_requires_every_provider_key() {
        let mut environment = TestEnvironment::valid();
        environment.set("WAVEFORM_REQUIRE_FULL_PROVIDER_CHAIN", "true");

        assert!(matches!(
            Settings::from_source(&environment),
            Err(SettingsError::Missing("WAVEFORM_GEMINI_API_KEY"))
        ));
    }

    #[test]
    fn production_rejects_insecure_database_transport() {
        let mut environment = TestEnvironment::valid();
        environment.set("WAVEFORM_ENVIRONMENT", "production");

        assert!(matches!(
            Settings::from_source(&environment),
            Err(SettingsError::Invalid {
                name: "WAVEFORM_DATABASE_URL",
                ..
            })
        ));
    }

    #[test]
    fn origin_rejects_paths_that_break_exact_origin_checks() {
        let mut environment = TestEnvironment::valid();
        environment.set(
            "SILICON_BRIEFCASE_URL",
            "https://briefcase.example.test/files",
        );

        assert!(matches!(
            Settings::from_source(&environment),
            Err(SettingsError::Invalid {
                name: "SILICON_BRIEFCASE_URL",
                ..
            })
        ));
    }

    #[test]
    fn runtime_environment_alias_is_case_insensitive() {
        assert_eq!(
            "PrOd".parse::<RuntimeEnvironment>(),
            Ok(RuntimeEnvironment::Production)
        );
    }
}
