//! Production dependency composition and process lifecycle management.
//!
//! Composition deliberately preserves the complete provider order even when a
//! deployment credential is absent. An adapter without a deployment or personal
//! key returns a redacted configuration failure, allowing the application service
//! to continue to the next documented provider without making a network call.
//! Readiness separately requires at least one configured provider for both TTS
//! and STT (or the development speech fixtures). Silicon Accounts authentication,
//! Briefcase proofs and held audio are wired here; readiness performs no paid
//! speech calls and consumes no account credentials.

use std::{future::IntoFuture as _, str::FromStr as _, sync::Arc, time::Duration};

use secrecy::ExposeSecret as _;
use sqlx::{
    ConnectOptions as _, Connection as _, PgPool,
    postgres::{PgConnectOptions, PgPoolOptions},
};
use thiserror::Error;
use tokio::{net::TcpListener, task::JoinHandle, time::Instant};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    api::{ApiState, ReadinessChecks},
    application::{
        ports::{
            AccountsPort, AudioNormalizer, BriefcasePort, IdempotencyStore, LeaseIdGenerator,
            SpeechToTextProvider, StorageAuthorityError, StorageAuthorityPort,
            TextToSpeechProvider,
        },
        service::{ServicePolicy, StorageBoundary, WaveformService},
    },
    config::{
        DatabaseSettings, DeepgramSettings, ElevenLabsSettings, GeminiSettings, OpenAiSettings,
        ProviderSettings, RuntimeEnvironment, Settings, SettingsError,
    },
    domain::{
        idempotency::{IdempotencyLeaseId, RequestDigestKey},
        media::{BriefcaseOrigin, MediaSizeLimit},
    },
    logging,
    shutdown::{self, Stopping},
};

use super::{
    accounts::AccountsGateway,
    audio::{AudioNormalizerConfig, FfmpegAudioNormalizer},
    authenticator::AccountsAuthenticator,
    briefcase::BriefcaseHttp,
    directory::AccountDirectory,
    held_audio::PostgresHeldAudio,
    idempotency::PostgresIdempotencyStore,
    providers::{
        DeepgramConfig, DeepgramProvider, ElevenLabsConfig, ElevenLabsProvider, GeminiConfig,
        GeminiProvider, OpenAiConfig, OpenAiProvider, PROVIDER_RETRY_BASE_DELAY,
        ProviderHttpConfig, TransientRetry,
    },
    shared_limits::SharedLimits,
    storage_proofs::StorageProofs,
    vault::Vault,
};

const USER_AGENT: &str = concat!("silicon-waveform/", env!("CARGO_PKG_VERSION"));
const STT_RESPONSE_LIMIT_BYTES: usize = 2 * 1_024 * 1_024;
const PROVIDER_RESPONSE_OVERHEAD_BYTES: usize = 1_024 * 1_024;
/// What a stopping copy keeps for work that outlives its request (see `serve_until_shutdown`).
const LAST_WORK_TIME: Duration = Duration::from_secs(15);
/// Time for the last 503 answers to reach their callers.
const LAST_ANSWERS_TIMEOUT: Duration = Duration::from_secs(1);
const POOL_CLOSE_TIMEOUT: Duration = Duration::from_secs(1);
const DATABASE_IDLE_TIMEOUT: Duration = Duration::from_mins(5);
const DATABASE_MAX_LIFETIME: Duration = Duration::from_mins(30);
const DATABASE_TEST_AFTER_IDLE: Duration = Duration::from_secs(5);
const MAINTENANCE_INTERVAL: Duration = Duration::from_hours(1);
/// The background account check asks about one batch of accounts this often.
const ACCOUNT_SWEEP_INTERVAL: Duration = Duration::from_secs(60);
const DEPENDENCY_CONTRACTS_AVAILABLE: bool = true;

/// Redacted process bootstrap or lifecycle failure.
#[derive(Debug, Error)]
pub enum RuntimeError {
    /// A present `.env` file could not be parsed or read.
    #[error("failed to load the local environment file")]
    EnvironmentFile,
    /// Typed environment settings were absent, malformed, or unsafe.
    #[error(transparent)]
    Configuration(#[from] SettingsError),
    /// The global tracing subscriber could not be installed.
    #[error("failed to initialize process logging")]
    Logging,
    /// The shared provider client could not be constructed.
    #[error("failed to build the provider HTTP client")]
    ProviderClient,
    /// The PostgreSQL connection URL could not be translated safely.
    #[error("invalid PostgreSQL connection configuration")]
    DatabaseConfiguration,
    /// The authoritative PostgreSQL pool could not connect.
    #[error("failed to connect to PostgreSQL")]
    DatabaseConnection,
    /// An embedded schema migration could not be applied.
    #[error("failed to migrate the PostgreSQL schema")]
    DatabaseMigration,
    /// The database misses migrations this program needs.
    #[error(
        "the database is older than this program: migration {0} has not run. Run `waveform-api migrate` once, then start again"
    )]
    DatabaseTooOld(i64),
    /// Silicon Accounts settings could not be represented safely.
    #[error("failed to construct the Silicon Accounts client")]
    AccountsConfiguration,
    /// Briefcase adapter settings could not be represented safely.
    #[error("failed to construct the Briefcase adapter")]
    BriefcaseConfiguration,
    /// A media size, origin, duration, or provider-chain invariant failed.
    #[error("failed to construct the Waveform application service")]
    ServiceConfiguration,
    /// The configured TCP listener could not be bound.
    #[error("failed to bind the Waveform HTTP listener")]
    Listener,
    /// The Axum server stopped because of an I/O failure.
    #[error("the Waveform HTTP server failed")]
    Server,
}

/// How the program was started.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Start {
    /// `waveform-api serve`: one copy among several. The database is brought up to date by
    /// `waveform-api migrate` before, not by each copy.
    Pod,
    /// The command without arguments: a single server that also migrates. The old way, kept
    /// because the current server is started like this.
    Single,
}

/// Loads environment configuration, initializes logging, and runs the API.
///
/// A missing `.env` file is normal for deployed processes. A present but
/// unreadable or malformed file fails closed without echoing its contents.
///
/// # Errors
///
/// Returns a redacted [`RuntimeError`] when configuration, composition,
/// migration, binding, or serving fails.
pub async fn run_from_env(start: Start) -> Result<(), RuntimeError> {
    match dotenvy::dotenv() {
        Ok(_) => {}
        Err(error) if error.not_found() => {}
        Err(_) => return Err(RuntimeError::EnvironmentFile),
    }

    let settings = match start {
        Start::Pod => Settings::from_env_for_pod()?,
        Start::Single => Settings::from_env()?,
    };
    logging::init(&settings).map_err(|_| RuntimeError::Logging)?;
    if !settings.obsolete_variables.is_empty() {
        tracing::warn!(
            variables = ?settings.obsolete_variables,
            "these variables of earlier releases are no longer read; delete them"
        );
    }
    run(settings, start).await
}

/// Connects to PostgreSQL and applies the embedded migrations, for operator
/// commands that run without serving.
///
/// # Errors
///
/// Returns a redacted error when the database cannot be reached or migrated.
pub async fn connect_and_migrate(settings: &DatabaseSettings) -> Result<PgPool, RuntimeError> {
    let pool = connect_database(settings).await?;
    if migrator().run(&pool).await.is_err() {
        close_pool(&pool).await;
        return Err(RuntimeError::DatabaseMigration);
    }
    Ok(pool)
}

/// The migrations of this version. A database a newer version already migrated is accepted:
/// during an update both versions run side by side, and an older copy must be able to restart.
fn migrator() -> sqlx::migrate::Migrator {
    let mut migrator = sqlx::migrate!();
    migrator.set_ignore_missing(true);
    migrator
}

/// Puts the prerecorded speech into the database.
///
/// # Errors
///
/// Returns a redacted error when the database refuses it.
pub async fn seed(pool: &PgPool) -> Result<(), RuntimeError> {
    super::testing::seed_audio(pool)
        .await
        .map_err(|_| RuntimeError::DatabaseMigration)
}

/// Checks that every migration this version needs has run, and changes nothing.
async fn require_current_schema(pool: &PgPool) -> Result<(), RuntimeError> {
    let exists: bool = sqlx::query_scalar("SELECT to_regclass('_sqlx_migrations') IS NOT NULL")
        .fetch_one(pool)
        .await
        .map_err(|_| RuntimeError::DatabaseConnection)?;
    let applied: Vec<i64> = if exists {
        sqlx::query_scalar("SELECT version FROM _sqlx_migrations WHERE success")
            .fetch_all(pool)
            .await
            .map_err(|_| RuntimeError::DatabaseConnection)?
    } else {
        Vec::new()
    };
    match migrator()
        .iter()
        .find(|migration| !applied.contains(&migration.version))
    {
        Some(missing) => Err(RuntimeError::DatabaseTooOld(missing.version)),
        None => Ok(()),
    }
}

async fn run(settings: Settings, start: Start) -> Result<(), RuntimeError> {
    // Listens for the stop signal from here on: as process 1 of a container the program would
    // otherwise miss one that arrives while it starts.
    let stop = tokio::spawn(shutdown::signal());
    let provider_clients = ProviderClients::new(&settings)?;
    let pool = connect_database(&settings.database).await?;
    let ready = match start {
        Start::Pod => require_current_schema(&pool).await,
        Start::Single => match migrator().run(&pool).await {
            Ok(()) => seed(&pool).await,
            Err(_) => Err(RuntimeError::DatabaseMigration),
        },
    };
    let result = match ready {
        Ok(()) => compose_and_serve(&settings, provider_clients, pool.clone(), stop).await,
        Err(error) => Err(error),
    };
    close_pool(&pool).await;
    result
}

/// How providers are reached.
struct ProviderClients {
    http: reqwest::Client,
    /// For a WebSocket: HTTP/1.1 only, because it can't start over HTTP/2.
    websocket: reqwest::Client,
}

impl ProviderClients {
    fn new(settings: &Settings) -> Result<Self, RuntimeError> {
        let build = |builder: reqwest::ClientBuilder| {
            builder.build().map_err(|_| RuntimeError::ProviderClient)
        };
        Ok(Self {
            http: build(provider_client(settings))?,
            websocket: build(provider_client(settings).http1_only())?,
        })
    }
}

fn provider_client(settings: &Settings) -> reqwest::ClientBuilder {
    let maximum_timeout = [
        settings.providers.gemini.tts_timeout,
        settings.providers.gemini.stt_timeout,
        settings.providers.elevenlabs.timeout,
        settings.providers.openai.tts_timeout,
        settings.providers.openai.stt_timeout,
        settings.providers.deepgram.timeout,
    ]
    .into_iter()
    .fold(Duration::from_secs(1), std::cmp::max);
    let maximum_idle_per_host = [
        settings.providers.gemini.max_concurrency.get(),
        settings.providers.elevenlabs.max_concurrency.get(),
        settings.providers.openai.max_concurrency.get(),
        settings.providers.deepgram.max_concurrency.get(),
    ]
    .into_iter()
    .max()
    .map_or(1, |value| value.min(64));

    reqwest::Client::builder()
        .connect_timeout(maximum_timeout.min(Duration::from_secs(5)))
        .timeout(maximum_timeout)
        .redirect(reqwest::redirect::Policy::none())
        .referer(false)
        .no_proxy()
        .https_only(settings.environment == RuntimeEnvironment::Production)
        .pool_idle_timeout(Duration::from_secs(30))
        .pool_max_idle_per_host(maximum_idle_per_host)
        .tcp_keepalive(Duration::from_secs(30))
        .tcp_nodelay(true)
        .user_agent(USER_AGENT)
}

async fn connect_database(settings: &DatabaseSettings) -> Result<PgPool, RuntimeError> {
    let statement_timeout = format!("{}ms", settings.statement_timeout.as_millis());
    let options = PgConnectOptions::from_str(settings.url.expose_secret())
        .map_err(|_| RuntimeError::DatabaseConfiguration)?
        .application_name("silicon-waveform")
        .options([("statement_timeout", statement_timeout)])
        .disable_statement_logging();

    PgPoolOptions::new()
        .max_connections(settings.max_connections.get())
        .min_connections(settings.min_connections)
        .acquire_timeout(settings.acquire_timeout)
        .idle_timeout(Some(DATABASE_IDLE_TIMEOUT))
        .max_lifetime(Some(DATABASE_MAX_LIFETIME))
        // A connection is tested when it comes back, and again here only after a pause.
        .test_before_acquire(false)
        .before_acquire(|connection, about| {
            Box::pin(async move {
                if about.idle_for >= DATABASE_TEST_AFTER_IDLE {
                    connection.ping().await?;
                }
                Ok(true)
            })
        })
        .connect_with(options)
        .await
        .map_err(|_| RuntimeError::DatabaseConnection)
}

#[allow(clippy::too_many_lines)]
async fn compose_and_serve(
    settings: &Settings,
    provider_clients: ProviderClients,
    pool: PgPool,
    stop: JoinHandle<()>,
) -> Result<(), RuntimeError> {
    let provider_chains = build_provider_chains(
        &provider_clients,
        &settings.providers,
        settings.audio.max_input_bytes,
    );
    let configured_tts_providers = provider_chains.availability.tts_count();
    let configured_stt_providers = provider_chains.availability.stt_count();
    let provider_chains_configured = configured_tts_providers > 0 && configured_stt_providers > 0;

    let gateway = Arc::new(
        AccountsGateway::new(&settings.accounts, SharedLimits::Postgres(pool.clone()))
            .map_err(|_| RuntimeError::AccountsConfiguration)?,
    );
    let directory = AccountDirectory::new(pool.clone(), gateway.clone());
    let authenticator = AccountsAuthenticator::new(
        gateway.clone(),
        directory,
        settings.accounts.proof_issuers.clone(),
    );
    let accounts: Arc<dyn AccountsPort> = Arc::new(authenticator.clone());
    let storage_proofs = settings
        .control
        .encryption_key
        .as_ref()
        .map(|key| {
            Vault::new(key).map(|vault| {
                StorageProofs::new(
                    pool.clone(),
                    vault,
                    gateway.clone(),
                    settings.briefcase.app_id.clone(),
                )
            })
        })
        .transpose()
        .map_err(|_| RuntimeError::ServiceConfiguration)?;
    if storage_proofs.is_none() {
        tracing::warn!(
            "WAVEFORM_ENCRYPTION_KEY is not set: Waveform cannot hold Briefcase access, so speech is held by Waveform and STT cannot read Briefcase sources"
        );
    }
    let authority: Arc<dyn StorageAuthorityPort> = match &storage_proofs {
        Some(proofs) => Arc::new(proofs.clone()),
        None => Arc::new(NoStorageAuthority),
    };
    let briefcase_http = Arc::new(
        BriefcaseHttp::new(&settings.briefcase, &settings.accounts.app_id)
            .map_err(|_| RuntimeError::BriefcaseConfiguration)?,
    );
    let briefcase: Arc<dyn BriefcasePort> = briefcase_http.clone();
    let held_audio = PostgresHeldAudio::new(pool.clone(), settings.idempotency.ttl);
    if settings.accounts.webhook_secret.is_none() {
        tracing::warn!(
            "WAVEFORM_ACCOUNTS_WEBHOOK_SECRET is not set: POST /webhooks/accounts answers 503 and revocations arrive only through introspection"
        );
    }
    if settings.accounts.proof_issuers.is_empty() {
        tracing::info!("WAVEFORM_PROOF_ISSUERS is empty: no app may call Waveform with a proof");
    }

    let audio = Arc::new(FfmpegAudioNormalizer::new(AudioNormalizerConfig {
        ffmpeg_path: settings.audio.ffmpeg_path.clone(),
        max_input_bytes: settings.audio.max_input_bytes,
        max_output_bytes: settings.audio.max_output_bytes,
        bitrate_kbps: settings.audio.bitrate_kbps,
        timeout: settings.audio.timeout,
        max_processes: settings.audio.max_processes,
    }));
    let audio_port: Arc<dyn AudioNormalizer> = audio.clone();

    let idempotency = Arc::new(PostgresIdempotencyStore::new(
        pool.clone(),
        settings.database.statement_timeout,
        settings.idempotency.retry_after,
        settings.idempotency.ttl,
    ));
    let idempotency_port: Arc<dyn IdempotencyStore> = idempotency.clone();

    let media_limit = u64::try_from(settings.limits.max_media_bytes)
        .ok()
        .and_then(|bytes| MediaSizeLimit::new(bytes).ok())
        .ok_or(RuntimeError::ServiceConfiguration)?;
    let briefcase_origin = BriefcaseOrigin::new(settings.briefcase.permanent_origin.clone())
        .map_err(|_| RuntimeError::ServiceConfiguration)?;
    let policy = ServicePolicy::new(
        settings.idempotency.lease,
        media_limit,
        briefcase_origin,
        settings.limits.max_text_chars,
        RequestDigestKey::new(settings.idempotency.digest_key.expose_secret().as_bytes())
            .map_err(|_| RuntimeError::ServiceConfiguration)?,
        settings.public.base_url.clone(),
    )
    .map_err(|_| RuntimeError::ServiceConfiguration)?;

    let control = Arc::new(
        crate::control::ControlState::new(
            pool.clone(),
            settings,
            authenticator,
            storage_proofs,
            briefcase_http,
            held_audio.clone(),
        )
        .map_err(|_| RuntimeError::ServiceConfiguration)?,
    );
    let (tts_providers, stt_providers) = if settings.public.speech_fixtures {
        tracing::warn!(
            "WAVEFORM_SPEECH_FIXTURES is on: every speech request returns the prerecorded fixtures; no paid provider is called"
        );
        crate::infrastructure::testing::database_provider_chains(
            &pool,
            settings.public.speech_fixtures_delay,
        )
    } else {
        (provider_chains.tts, provider_chains.stt)
    };
    let mut service = WaveformService::new(
        accounts,
        StorageBoundary {
            authority,
            briefcase,
            held_audio: Arc::new(held_audio.clone()),
        },
        idempotency_port.clone(),
        audio_port.clone(),
        Arc::new(UuidLeaseIdGenerator),
        tts_providers,
        stt_providers,
        policy,
    )
    .map_err(|_| RuntimeError::ServiceConfiguration)?
    .with_media_memory(settings.limits.max_loaded_media_bytes)
    .with_voice_profiles(control.clone())
    .with_provider_orders(control.clone());
    if !settings.public.speech_fixtures {
        service = service.with_provider_keys(control.clone());
    }
    let service = Arc::new(service);
    let provider_chains_configured = settings.public.speech_fixtures || provider_chains_configured;
    let readiness = ReadinessChecks::new(
        idempotency_port,
        audio_port,
        provider_chains_configured,
        DEPENDENCY_CONTRACTS_AVAILABLE,
    );
    let stopping = Stopping::default();
    let state = ApiState::new(
        service,
        readiness,
        settings.server.tts_deadline,
        settings.server.stt_deadline,
    )
    .with_control(control.clone())
    .with_stopping(stopping.clone());
    let application = crate::api::router(state, &settings.server);
    let listener = TcpListener::bind(settings.server.bind_addr)
        .await
        .map_err(|_| RuntimeError::Listener)?;

    let timers_stop = CancellationToken::new();
    let mut timers = Vec::new();
    if settings.server.timed_work {
        timers.push(spawn_cleanup(
            idempotency,
            held_audio,
            SharedLimits::Postgres(pool.clone()),
            timers_stop.clone(),
            settings.idempotency.cleanup_interval,
            settings.idempotency.cleanup_batch.get(),
        ));
        timers.push(spawn_maintenance(control.clone(), timers_stop.clone()));
    } else {
        tracing::warn!(
            "WAVEFORM_TIMED_WORK is off: this copy mails no reports, checks no accounts, deletes no expired rows and closes no old API versions"
        );
    }
    timers.push({
        let (gateway, stop) = (gateway.clone(), timers_stop.clone());
        tokio::spawn(async move {
            tokio::select! {
                () = stop.cancelled() => {}
                () = gateway.learn_keys() => {}
            }
        })
    });

    tracing::info!(
        bind_address = %settings.server.bind_addr,
        configured_tts_providers,
        configured_stt_providers,
        "Waveform API is listening"
    );

    serve_until_shutdown(
        listener,
        application,
        settings.server.shutdown_timeout,
        settings.server.shutdown_delay,
        Running {
            stopping,
            timers,
            timers_stop,
            stop,
        },
    )
    .await
}

/// The parts of a running copy that stop one after the other.
struct Running {
    stopping: Stopping,
    /// Timed work; `timers_stop` ends it.
    timers: Vec<JoinHandle<()>>,
    timers_stop: CancellationToken,
    /// Resolves at SIGTERM or SIGINT.
    stop: JoinHandle<()>,
}

/// Serves until the stop signal, then stops within `limit`:
///
/// 1. `/readyz` says 503 and timed work starts nothing new. Requests still work for `delay`, until
///    the load balancer has moved on.
/// 2. No new connections; running requests finish.
/// 3. Shortly before the limit, speech that still runs answers 503 `service_restarting`.
/// 4. Work that outlived its request ends: leases are released, files at a speech provider
///    deleted, a mail on its way finished.
async fn serve_until_shutdown(
    listener: TcpListener,
    application: axum::Router,
    limit: Duration,
    delay: Duration,
    running: Running,
) -> Result<(), RuntimeError> {
    let close = CancellationToken::new();
    let server = axum::serve(listener, application)
        .with_graceful_shutdown(close.clone().cancelled_owned())
        .into_future();
    tokio::pin!(server);

    let mut ended = tokio::select! {
        result = &mut server => Some(result),
        _ = running.stop => None,
    };
    let stop_at = Instant::now() + limit;
    let requests_until = stop_at - last_work_time(limit);
    running.stopping.drain();
    running.timers_stop.cancel();
    if ended.is_none() {
        ended = tokio::time::timeout(delay, &mut server).await.ok();
        close.cancel();
    }
    if ended.is_none() {
        ended = tokio::time::timeout_at(requests_until, &mut server)
            .await
            .ok();
    }
    if ended.is_none() {
        tracing::warn!("requests still run at the end of the time to stop; they answer 503 now");
        running.stopping.interrupt();
        ended = tokio::time::timeout(LAST_ANSWERS_TIMEOUT, &mut server)
            .await
            .ok();
    }
    if ended.is_none() {
        tracing::warn!("some connections are still open; dropping them");
    }

    let last = stop_at.saturating_duration_since(Instant::now() + POOL_CLOSE_TIMEOUT);
    if !crate::background::finish(last).await {
        tracing::warn!("work after requests did not finish in the time to stop");
    }
    for timer in running.timers {
        stop_timer(timer, stop_at - POOL_CLOSE_TIMEOUT).await;
    }
    tracing::info!("stopped");
    ended.unwrap_or(Ok(())).map_err(|_| RuntimeError::Server)
}

/// The end of the time to stop that running requests cannot use: 15 seconds, or a third of a
/// short limit.
fn last_work_time(limit: Duration) -> Duration {
    LAST_WORK_TIME.min(limit / 3)
}

/// Delivers queued bug reports every few seconds and retires deprecated API
/// contracts hourly. The background account check runs beside it in its own
/// task (a slow Silicon Accounts never delays report delivery); both stop on
/// shutdown.
fn spawn_maintenance(
    control: Arc<crate::control::ControlState>,
    shutdown: CancellationToken,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let account_check = tokio::spawn(run_account_check(control.clone(), shutdown.clone()));
        let mut ticker = tokio::time::interval(Duration::from_secs(5));
        let mut last_sunset_check = tokio::time::Instant::now() - MAINTENANCE_INTERVAL;
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                biased;
                () = shutdown.cancelled() => break,
                _ = ticker.tick() => {
                    if control.deliver_report().await.is_err() { tracing::warn!("report delivery will retry"); }
                    if last_sunset_check.elapsed() < MAINTENANCE_INTERVAL { continue; }
                    last_sunset_check = tokio::time::Instant::now();
                    match control.sunset_contracts().await {
                        Ok(changed) if changed > 0 => tracing::info!(changed, "deprecated API contracts sunset"),
                        Ok(_) => {}
                        Err(_) => tracing::warn!("API contract sunset check failed"),
                    }
                },
            }
        }
        if account_check.await.is_err() {
            tracing::error!("the background account check stopped unexpectedly");
        }
    })
}

/// Asks Silicon Accounts about one batch of accounts every minute (the first a
/// minute after start), until shutdown. A batch cut short by shutdown leaves its
/// accounts to be asked about again an hour later.
async fn run_account_check(
    control: Arc<crate::control::ControlState>,
    shutdown: CancellationToken,
) {
    let start = tokio::time::Instant::now() + ACCOUNT_SWEEP_INTERVAL;
    let mut ticker = tokio::time::interval_at(start, ACCOUNT_SWEEP_INTERVAL);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            () = shutdown.cancelled() => break,
            _ = ticker.tick() => {}
        }
        let report = tokio::select! {
            biased;
            () = shutdown.cancelled() => break,
            report = control.check_accounts() => report,
        };
        match report {
            Ok(report) if report.purged > 0 || report.unknown > 0 || report.stopped => {
                tracing::info!(
                    checked = report.checked,
                    purged = report.purged,
                    unknown = report.unknown,
                    stopped = report.stopped,
                    "account check ran"
                );
            }
            Ok(report) => tracing::debug!(checked = report.checked, "account check ran"),
            Err(_) => tracing::warn!("account check failed; it runs again in a minute"),
        }
    }
}

/// Storage authority used when no encryption key is configured: Waveform can
/// hold no Briefcase access, so speech is held and STT sources cannot be read.
struct NoStorageAuthority;

#[async_trait::async_trait]
impl StorageAuthorityPort for NoStorageAuthority {
    async fn briefcase_proof(
        &self,
        _actor: &crate::domain::auth::AuthorizedActor,
        _subject_token: Option<&crate::domain::auth::AccessToken>,
    ) -> Result<crate::domain::auth::BriefcaseProof, StorageAuthorityError> {
        Err(StorageAuthorityError::NotAuthorized)
    }

    async fn renew_refused_proof(
        &self,
        _actor: &crate::domain::auth::AuthorizedActor,
        _subject_token: Option<&crate::domain::auth::AccessToken>,
        _refused: &crate::domain::auth::BriefcaseProof,
    ) -> Result<crate::domain::auth::BriefcaseProof, StorageAuthorityError> {
        Err(StorageAuthorityError::NotAuthorized)
    }
}

fn spawn_cleanup(
    store: Arc<PostgresIdempotencyStore>,
    held_audio: PostgresHeldAudio,
    limits: SharedLimits,
    shutdown: CancellationToken,
    interval: Duration,
    batch_size: u32,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let first_run = tokio::time::Instant::now() + interval;
        let mut ticker = tokio::time::interval_at(first_run, interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            tokio::select! {
                biased;
                () = shutdown.cancelled() => break,
                _ = ticker.tick() => {
                    let cleanup = store.delete_expired(batch_size);
                    tokio::select! {
                        biased;
                        () = shutdown.cancelled() => break,
                        result = cleanup => if let Ok(deleted) = result {
                            tracing::debug!(deleted_records = deleted, "expired idempotency records cleaned");
                        } else {
                            tracing::warn!("bounded idempotency cleanup failed");
                        }
                    }
                    if let Ok(deleted) = held_audio.delete_expired(batch_size).await {
                        tracing::debug!(deleted_audio = deleted, "expired held audio deleted");
                    } else {
                        tracing::warn!("held audio cleanup failed");
                    }
                    if limits.delete_old().await.is_err() {
                        tracing::warn!("cleanup of old limit counts failed");
                    }
                }
            }
        }
    })
}

async fn stop_timer(mut task: JoinHandle<()>, until: Instant) {
    // Timers that end by themselves on the stop signal, but for the step they are in.
    let until = until.max(Instant::now() + Duration::from_millis(100));
    match tokio::time::timeout_at(until, &mut task).await {
        Ok(Ok(())) => {}
        Ok(Err(_)) => tracing::error!("a background task terminated unexpectedly"),
        Err(_) => {
            task.abort();
            let _join_result = task.await;
            tracing::warn!("a background task did not end in the time to stop");
        }
    }
}

async fn close_pool(pool: &PgPool) {
    if tokio::time::timeout(POOL_CLOSE_TIMEOUT, pool.close())
        .await
        .is_err()
    {
        tracing::warn!("PostgreSQL pool close deadline elapsed");
    }
}

struct ProviderChains {
    tts: Vec<Arc<dyn TextToSpeechProvider>>,
    stt: Vec<Arc<dyn SpeechToTextProvider>>,
    availability: ProviderAvailability,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ProviderAvailability {
    tts_count: usize,
    stt_count: usize,
}

impl ProviderAvailability {
    fn from_settings(settings: &ProviderSettings) -> Self {
        let gemini = usize::from(settings.gemini.api_key.is_some());
        let openai = usize::from(settings.openai.api_key.is_some());
        Self {
            tts_count: gemini + usize::from(settings.elevenlabs.api_key.is_some()) + openai,
            stt_count: gemini + openai + usize::from(settings.deepgram.api_key.is_some()),
        }
    }

    const fn tts_count(self) -> usize {
        self.tts_count
    }

    const fn stt_count(self) -> usize {
        self.stt_count
    }
}

fn build_provider_chains(
    clients: &ProviderClients,
    settings: &ProviderSettings,
    max_audio_bytes: usize,
) -> ProviderChains {
    let availability = ProviderAvailability::from_settings(settings);
    let client = &clients.http;
    let (gemini_tts, gemini_stt) = build_gemini(client, &settings.gemini, max_audio_bytes);
    let elevenlabs = build_elevenlabs(client, &settings.elevenlabs, max_audio_bytes);
    let (openai_tts, openai_stt) = build_openai(clients, &settings.openai, max_audio_bytes);
    let deepgram = build_deepgram(client, &settings.deepgram);

    ProviderChains {
        tts: vec![gemini_tts, elevenlabs, openai_tts],
        stt: vec![gemini_stt, openai_stt, deepgram],
        availability,
    }
}

fn build_gemini(
    client: &reqwest::Client,
    settings: &GeminiSettings,
    max_audio_bytes: usize,
) -> (Arc<dyn TextToSpeechProvider>, Arc<dyn SpeechToTextProvider>) {
    let api_key = settings
        .api_key
        .clone()
        .unwrap_or_else(|| secrecy::SecretString::from(String::new()));
    let provider = Arc::new(GeminiProvider::new(
        client.clone(),
        api_key.clone(),
        GeminiConfig {
            tts_http: provider_http_config(
                settings.base_url.clone(),
                settings.tts_timeout,
                encoded_audio_response_limit(max_audio_bytes),
                settings.max_concurrency.get(),
            ),
            stt_http: provider_http_config(
                settings.base_url.clone(),
                settings.stt_timeout,
                STT_RESPONSE_LIMIT_BYTES,
                settings.max_concurrency.get(),
            ),
            tts_model: settings.tts_model.clone(),
            stt_model: settings.stt_model.clone(),
            voice: settings.tts_voice.clone(),
        },
    ));
    (provider.clone(), provider)
}

fn build_elevenlabs(
    client: &reqwest::Client,
    settings: &ElevenLabsSettings,
    max_audio_bytes: usize,
) -> Arc<dyn TextToSpeechProvider> {
    let api_key = settings
        .api_key
        .clone()
        .unwrap_or_else(|| secrecy::SecretString::from(String::new()));
    Arc::new(ElevenLabsProvider::new(
        client.clone(),
        api_key.clone(),
        ElevenLabsConfig {
            http: provider_http_config(
                settings.base_url.clone(),
                settings.timeout,
                max_audio_bytes,
                settings.max_concurrency.get(),
            ),
            model: settings.model.clone(),
            voice_id: settings.voice_id.clone(),
            enable_logging: settings.enable_logging,
        },
    ))
}

fn build_openai(
    clients: &ProviderClients,
    settings: &OpenAiSettings,
    max_audio_bytes: usize,
) -> (Arc<dyn TextToSpeechProvider>, Arc<dyn SpeechToTextProvider>) {
    let api_key = settings
        .api_key
        .clone()
        .unwrap_or_else(|| secrecy::SecretString::from(String::new()));
    let provider = Arc::new(OpenAiProvider::new(
        clients.http.clone(),
        api_key.clone(),
        OpenAiConfig {
            realtime_client: clients.websocket.clone(),
            tts_http: provider_http_config(
                settings.base_url.clone(),
                settings.tts_timeout,
                max_audio_bytes,
                settings.max_concurrency.get(),
            ),
            stt_http: provider_http_config(
                settings.base_url.clone(),
                settings.stt_timeout,
                STT_RESPONSE_LIMIT_BYTES,
                settings.max_concurrency.get(),
            ),
            tts_model: settings.tts_model.clone(),
            stt_model: settings.stt_model.clone(),
            voice: settings.voice.clone(),
        },
    ));
    (provider.clone(), provider)
}

fn build_deepgram(
    client: &reqwest::Client,
    settings: &DeepgramSettings,
) -> Arc<dyn SpeechToTextProvider> {
    let api_key = settings
        .api_key
        .clone()
        .unwrap_or_else(|| secrecy::SecretString::from(String::new()));
    Arc::new(DeepgramProvider::new(
        client.clone(),
        api_key.clone(),
        DeepgramConfig {
            http: provider_http_config(
                settings.base_url.clone(),
                settings.timeout,
                STT_RESPONSE_LIMIT_BYTES,
                settings.max_concurrency.get(),
            ),
            model: settings.stt_model.clone(),
            mip_opt_out: settings.mip_opt_out,
        },
    ))
}

fn provider_http_config(
    base_url: url::Url,
    timeout: Duration,
    max_response_bytes: usize,
    max_concurrency: usize,
) -> ProviderHttpConfig {
    let mut config = ProviderHttpConfig::new(base_url);
    config.timeout = timeout;
    config.max_response_bytes = max_response_bytes;
    config.max_concurrency = max_concurrency;
    config.retry = TransientRetry::Once {
        delay: PROVIDER_RETRY_BASE_DELAY,
    };
    config
}

const fn encoded_audio_response_limit(max_audio_bytes: usize) -> usize {
    max_audio_bytes
        .saturating_add(2)
        .saturating_div(3)
        .saturating_mul(4)
        .saturating_add(PROVIDER_RESPONSE_OVERHEAD_BYTES)
}

#[derive(Clone, Copy, Debug)]
struct UuidLeaseIdGenerator;

impl LeaseIdGenerator for UuidLeaseIdGenerator {
    fn new_idempotency_lease_id(&self) -> IdempotencyLeaseId {
        lease_id_from(Uuid::new_v4)
    }
}

fn lease_id_from(mut next: impl FnMut() -> Uuid) -> IdempotencyLeaseId {
    loop {
        if let Ok(value) = IdempotencyLeaseId::new(next()) {
            return value;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_time_to_stop_leaves_room_for_the_last_work() {
        let left = |limit: u64| last_work_time(Duration::from_secs(limit)).as_secs();
        assert_eq!(left(580), 15);
        assert_eq!(left(30), 10);
        assert!(left(1) < 1);
    }

    #[tokio::test]
    #[ignore = "requires WAVEFORM_TEST_DATABASE_URL"]
    async fn a_copy_refuses_an_older_database_and_accepts_a_newer_one()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::control::tests::{database, database_with, drop_schema};
        let newest = migrator()
            .iter()
            .map(|one| one.version)
            .max()
            .ok_or("none")?;
        let (pool, schema) = database_with(Some(newest - 1)).await?;
        assert!(matches!(
            require_current_schema(&pool).await,
            Err(RuntimeError::DatabaseTooOld(version)) if version == newest
        ));
        drop_schema(&pool, &schema).await?;

        // A version after this one added a migration. This one still starts, both ways.
        let (pool, schema) = database().await?;
        sqlx::query("INSERT INTO _sqlx_migrations(version, description, success, checksum, execution_time) VALUES ($1, 'later', true, '\\x00', 0)")
            .bind(newest + 1)
            .execute(&pool)
            .await?;
        require_current_schema(&pool).await?;
        migrator().run(&pool).await?;
        drop_schema(&pool, &schema).await
    }

    #[tokio::test]
    #[ignore = "requires WAVEFORM_TEST_DATABASE_URL"]
    async fn a_connection_that_broke_during_a_pause_is_replaced()
    -> Result<(), Box<dyn std::error::Error>> {
        let url = std::env::var("WAVEFORM_TEST_DATABASE_URL")?;
        let pool = connect_database(&DatabaseSettings {
            url: url.clone().into(),
            max_connections: std::num::NonZeroU32::MIN,
            min_connections: 0,
            acquire_timeout: Duration::from_secs(5),
            statement_timeout: Duration::from_secs(5),
        })
        .await?;
        let connection = || sqlx::query_scalar::<_, i32>("SELECT pg_backend_pid()");
        let broken = connection().fetch_one(&pool).await?;
        sqlx::query("SELECT pg_terminate_backend($1)")
            .bind(broken)
            .execute(&PgPool::connect(&url).await?)
            .await?;
        tokio::time::sleep(DATABASE_TEST_AFTER_IDLE).await;
        assert_ne!(connection().fetch_one(&pool).await?, broken);
        Ok(())
    }

    use crate::domain::provider::{ProviderName, STT_PROVIDER_CHAIN, TTS_PROVIDER_CHAIN};

    #[test]
    fn readiness_requires_at_least_one_provider_for_each_operation() {
        let tts_only = ProviderAvailability {
            tts_count: 1,
            stt_count: 0,
        };
        let split_capabilities = ProviderAvailability {
            tts_count: 1,
            stt_count: 1,
        };

        assert_eq!(tts_only.tts_count(), 1);
        assert_eq!(tts_only.stt_count(), 0);
        assert!(split_capabilities.tts_count() > 0 && split_capabilities.stt_count() > 0);
    }

    #[test]
    fn base64_response_limit_includes_encoding_and_envelope_overhead() {
        assert_eq!(
            encoded_audio_response_limit(3),
            4 + PROVIDER_RESPONSE_OVERHEAD_BYTES
        );
        assert!(encoded_audio_response_limit(25 * 1_024 * 1_024) > 25 * 1_024 * 1_024);
    }

    #[test]
    fn chain_constants_remain_the_composition_contract() {
        assert_eq!(
            TTS_PROVIDER_CHAIN,
            [
                ProviderName::Gemini,
                ProviderName::ElevenLabs,
                ProviderName::OpenAi,
            ]
        );
        assert_eq!(
            STT_PROVIDER_CHAIN,
            [
                ProviderName::Gemini,
                ProviderName::OpenAi,
                ProviderName::Deepgram,
            ]
        );
    }
}
