//! Silicon Accounts gateway: local access-token verification against a cached
//! key set, proof verification and issuance, introspection and account lookups.
//!
//! Every call goes through `silicon-accounts-client`, except proof refresh:
//! version 0.9.1 cannot attach an `Idempotency-Key` to `POST /v1/proofs/refresh`,
//! and a retried refresh must return the same rotated tokens, so that one call is
//! made directly with Waveform's app credentials.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use secrecy::{ExposeSecret as _, SecretString};
use sha2::{Digest as _, Sha256};
use silicon_accounts_client::{
    AccountSummary, AccountsClient, AppClient, Claims, Error as ClientError, IssueUserVerification,
    IssuedProof, Jwks, OidcDiscovery, ProofRef, ProofVerification, TokenError, VerifyOptions,
};
use tokio::sync::RwLock;

use crate::{
    application::ports::AccountsError, config::AccountsSettings, domain::auth::AuthFailure,
};

const USER_AGENT: &str = concat!("silicon-waveform/", env!("CARGO_PKG_VERSION"));
/// Sent as `off` on the call Waveform makes itself, as `silicon-accounts-client` does on every
/// call: Waveform records no telemetry and asks Silicon Accounts to record none.
const TELEMETRY_HEADER: &str = "X-Accounts-Telemetry";
/// Keys are re-read at least this often even when every `kid` is known.
const JWKS_MAX_AGE: Duration = Duration::from_secs(3_600);
/// An unknown `kid` triggers at most one refetch per this interval.
const JWKS_REFETCH_INTERVAL: Duration = Duration::from_secs(30);
/// Introspection answers are reused this long (revocation visible within 30 s).
const INTROSPECTION_TTL: Duration = Duration::from_secs(30);
const INTROSPECTION_CACHE_LIMIT: usize = 10_000;
/// Accounts allows 600 lookups per minute per app; one replica uses at most half.
const LOOKUPS_PER_MINUTE: u32 = 300;
/// Of those, accounts that callers name (`?account=`) may use at most this many…
const SELECTOR_LOOKUPS_PER_MINUTE: u32 = 100;
/// …and the background account check at most this many, so custodian checks and a
/// Silicon's first lookup always keep at least 150 a minute for themselves.
const SWEEP_LOOKUPS_PER_MINUTE: u32 = 50;

/// Why Waveform looks an account up. Each purpose has its own share of the
/// per-minute lookup budget, so no caller can starve the others.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LookupPurpose {
    /// Confirming a Silicon's custodian, a Silicon's first lookup, an operator
    /// command. May use the whole budget.
    Authorization,
    /// Resolving an account a caller named (`?account=`); at most
    /// [`SELECTOR_LOOKUPS_PER_MINUTE`].
    Selector,
    /// The background account check; at most [`SWEEP_LOOKUPS_PER_MINUTE`].
    Sweep,
}

/// What Silicon Accounts answered about one account.
#[derive(Clone, Debug, PartialEq)]
pub enum Lookup {
    /// The account exists.
    Found(Box<AccountSummary>),
    /// No account has this uuid or id (or the value cannot be one).
    NotFound,
    /// The account was deleted (`404 account_deleted`, or status `deleted`).
    Deleted,
}

/// Why a proof could not be issued or refreshed.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum ProofError {
    /// Accounts refused (invalid subject token, revoked or reused refresh token, inactive membership…).
    #[error("Silicon Accounts refused the proof")]
    Refused {
        /// Why, as Accounts says it: `error.details.reason` (e.g. `revoked_by_account`,
        /// `sign_in_revoked`) when it gives one, else the error code (e.g. `proof_expired`).
        reason: Option<String>,
    },
    /// Accounts could not be reached or failed.
    #[error("Silicon Accounts is unavailable")]
    Unavailable,
    /// Accounts did not answer in time.
    #[error("Silicon Accounts timed out")]
    Timeout,
}

impl ProofError {
    /// A refusal because the account (or the issuing app's owner) revoked the proof
    /// on purpose, as opposed to the proof ending with the sign-in it stood on.
    #[must_use]
    pub fn is_explicit_revocation(&self) -> bool {
        matches!(self, Self::Refused { reason: Some(reason) }
            if matches!(reason.as_str(), "revoked_by_account" | "revoked_by_owner"))
    }
}

#[derive(Default)]
struct JwksState {
    keys: Option<Arc<Jwks>>,
    fetched_at: Option<Instant>,
    /// Last refetch forced by a token naming an unknown `kid` (rate-limited).
    last_forced: Option<Instant>,
}

struct LookupBudget {
    window_started: Instant,
    used: u32,
    selector: u32,
    sweep: u32,
}

/// Completes settings that name only the backend of a Silicon Accounts: reads its issuer and
/// where its signing keys are from `/.well-known/openid-configuration` there. Settings that
/// already know the issuer are returned as they are, without a request.
///
/// # Errors
///
/// Says what is wrong when the backend does not answer with a usable document.
pub async fn discover(settings: &AccountsSettings) -> Result<AccountsSettings, String> {
    if settings.public_url.is_some() {
        return Ok(settings.clone());
    }
    let mut address = settings.api_url.clone();
    address.set_path("/.well-known/openid-configuration");
    let failed = |reason: &str| {
        format!(
            "{address} did not say who issues this Silicon Accounts' tokens: {reason}. \
             Check SILICON_ACCOUNTS_BACKEND_URL."
        )
    };
    let document: OidcDiscovery = async {
        reqwest::Client::builder()
            .timeout(settings.timeout)
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(USER_AGENT)
            .build()?
            .get(address.clone())
            .send()
            .await?
            .error_for_status()?
            .json()
            .await
    }
    .await
    .map_err(|error: reqwest::Error| {
        failed(&match error.status() {
            Some(status) => format!("it answered HTTP {status}"),
            None if error.is_timeout() => "it did not answer in time".to_owned(),
            None if error.is_decode() => "the answer is not an OpenID configuration".to_owned(),
            None => "it could not be reached".to_owned(),
        })
    })?;
    // Plain http is accepted for the rest only where it was accepted for the backend itself:
    // a loopback host outside production.
    let secure = |url: &url::Url| {
        url.scheme() == "https"
            || (url.scheme() == "http"
                && settings.api_url.scheme() == "http"
                && crate::domain::media::is_loopback_host(url))
    };
    let issuer = url::Url::parse(&document.issuer)
        .ok()
        .filter(|url| secure(url) && url.origin().ascii_serialization() == document.issuer)
        .ok_or_else(|| failed("its `issuer` is not an https origin"))?;
    let keys_url = url::Url::parse(&document.jwks_uri)
        .ok()
        .filter(secure)
        .ok_or_else(|| failed("its `jwks_uri` is not an https address"))?;
    Ok(AccountsSettings {
        public_url: Some(issuer),
        keys_url: Some(keys_url),
        ..settings.clone()
    })
}

/// Shared, cheap-to-clone handle to Silicon Accounts for Waveform's app.
pub struct AccountsGateway {
    client: AccountsClient,
    http: reqwest::Client,
    api_url: url::Url,
    keys_url: Option<url::Url>,
    app_id: String,
    app_secret: SecretString,
    issuer: String,
    timeout: Duration,
    jwks: RwLock<JwksState>,
    introspections: Mutex<HashMap<[u8; 32], (bool, Instant)>>,
    lookups: Mutex<LookupBudget>,
}

impl std::fmt::Debug for AccountsGateway {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AccountsGateway")
            .field("api_url", &self.api_url.as_str())
            .field("app_id", &self.app_id)
            .field("issuer", &self.issuer)
            .finish_non_exhaustive()
    }
}

impl AccountsGateway {
    /// Builds the gateway from validated settings.
    ///
    /// # Errors
    ///
    /// Returns a redacted reason when the client cannot be constructed.
    pub fn new(settings: &AccountsSettings) -> Result<Self, &'static str> {
        let issuer = settings
            .issuer()
            .ok_or("the issuer of this Silicon Accounts is not known yet")?;
        // Configuration already refused plain http for anything but loopback hosts.
        let insecure = settings.api_url.scheme() == "http";
        let client = AccountsClient::builder()
            .base_url(settings.api_url.as_str().trim_end_matches('/'))
            .allow_insecure_http(insecure)
            .timeout(settings.timeout)
            .connect_timeout(settings.timeout.min(Duration::from_secs(5)))
            .user_agent(USER_AGENT)
            .max_retries(1)
            .build()
            .map_err(|_| "could not construct the Silicon Accounts client")?;
        let http = reqwest::Client::builder()
            .timeout(settings.timeout)
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(USER_AGENT)
            .build()
            .map_err(|_| "could not construct the Silicon Accounts HTTP client")?;
        Ok(Self {
            client,
            http,
            api_url: settings.api_url.clone(),
            keys_url: settings.keys_url.clone(),
            app_id: settings.app_id.clone(),
            app_secret: settings.app_secret.clone(),
            issuer,
            timeout: settings.timeout,
            jwks: RwLock::new(JwksState::default()),
            introspections: Mutex::new(HashMap::new()),
            lookups: Mutex::new(LookupBudget {
                window_started: Instant::now(),
                used: 0,
                selector: 0,
                sweep: 0,
            }),
        })
    }

    /// Waveform's own app id.
    #[must_use]
    pub fn app_id(&self) -> &str {
        &self.app_id
    }

    /// The Accounts public URL tokens are issued by.
    #[must_use]
    pub fn issuer(&self) -> &str {
        &self.issuer
    }

    fn app(&self) -> AppClient<'_> {
        self.client.as_app(
            self.app_id.clone(),
            self.app_secret.expose_secret().to_owned(),
        )
    }

    async fn bounded<T>(
        &self,
        call: impl Future<Output = Result<T, ClientError>>,
    ) -> Result<Result<T, ClientError>, AccountsError> {
        tokio::time::timeout(self.timeout, call)
            .await
            .map_err(|_| AccountsError::Timeout)
    }

    /// The published signing keys, from the address Silicon Accounts gave for them.
    async fn fetch_keys(&self) -> Option<Jwks> {
        let Some(url) = &self.keys_url else {
            return self.client.jwks().await.ok();
        };
        let response = self.http.get(url.clone()).send().await.ok()?;
        response.error_for_status().ok()?.json().await.ok()
    }

    async fn key_set(&self, unknown_kid: bool) -> Result<Arc<Jwks>, AccountsError> {
        {
            let state = self.jwks.read().await;
            if let (Some(keys), Some(fetched_at)) = (&state.keys, state.fetched_at)
                && !unknown_kid
                && fetched_at.elapsed() < JWKS_MAX_AGE
            {
                return Ok(keys.clone());
            }
        }
        // Single flight: the write lock is held while fetching.
        let mut state = self.jwks.write().await;
        if let (Some(keys), Some(fetched_at)) = (&state.keys, state.fetched_at) {
            let recently_forced = state
                .last_forced
                .is_some_and(|forced| forced.elapsed() < JWKS_REFETCH_INTERVAL);
            if (!unknown_kid && fetched_at.elapsed() < JWKS_MAX_AGE)
                || (unknown_kid && recently_forced)
            {
                return Ok(keys.clone());
            }
        }
        if unknown_kid {
            state.last_forced = Some(Instant::now());
        }
        match tokio::time::timeout(self.timeout, self.fetch_keys()).await {
            Ok(Some(keys)) => {
                let keys = Arc::new(keys);
                state.keys = Some(keys.clone());
                state.fetched_at = Some(Instant::now());
                Ok(keys)
            }
            failure => {
                tracing::warn!(
                    timed_out = failure.is_err(),
                    "could not fetch the Silicon Accounts signing keys"
                );
                // A stale key set still verifies tokens signed by known keys.
                state.keys.clone().ok_or(AccountsError::Unavailable)
            }
        }
    }

    /// Verifies a Waveform access token locally: `EdDSA` signature by a published
    /// key, `aud` = Waveform, `iss` = the configured Accounts URL, `exp`/`nbf`.
    ///
    /// # Errors
    ///
    /// [`AccountsError::Rejected`] with the exact reason, or `Unavailable` when no
    /// key set could ever be fetched.
    pub async fn verify_access_token(&self, token: &str) -> Result<Claims, AccountsError> {
        let options = VerifyOptions::for_app(&self.app_id).with_issuer(self.issuer.clone());
        let keys = self.key_set(false).await?;
        match silicon_accounts_client::verify_access_token(&keys, token, &options) {
            Err(ClientError::Token(TokenError::UnknownKey { .. })) => {
                let refreshed = self.key_set(true).await?;
                silicon_accounts_client::verify_access_token(&refreshed, token, &options)
                    .map_err(|error| token_failure(&error))
            }
            other => other.map_err(|error| token_failure(&error)),
        }
    }

    /// The account behind an access token, as Accounts shows it to Waveform
    /// (`GET /v1/userinfo`): display name, photo and profile version.
    ///
    /// # Errors
    ///
    /// `Unavailable`/`Timeout` when Accounts cannot answer or refuses the token.
    pub async fn userinfo(
        &self,
        token: &str,
    ) -> Result<silicon_accounts_client::UserInfo, AccountsError> {
        self.bounded(self.app().userinfo(token))
            .await?
            .map_err(|_| AccountsError::Unavailable)
    }

    /// Asks Accounts whether a token is still active (sees revocation at once).
    /// Answers are cached for 30 seconds per token.
    ///
    /// # Errors
    ///
    /// `Unavailable`/`Timeout` when Accounts cannot answer.
    pub async fn introspect_active(&self, token: &str) -> Result<bool, AccountsError> {
        let digest: [u8; 32] = Sha256::digest(token.as_bytes()).into();
        if let Ok(cache) = self.introspections.lock()
            && let Some((active, checked)) = cache.get(&digest)
            && checked.elapsed() < INTROSPECTION_TTL
        {
            return Ok(*active);
        }
        let answer = self.bounded(self.app().introspect(token)).await?;
        let active = answer.map_err(|_| AccountsError::Unavailable)?.active;
        if let Ok(mut cache) = self.introspections.lock() {
            if cache.len() >= INTROSPECTION_CACHE_LIMIT {
                cache.retain(|_, (_, checked)| checked.elapsed() < INTROSPECTION_TTL);
                if cache.len() >= INTROSPECTION_CACHE_LIMIT {
                    cache.clear();
                }
            }
            cache.insert(digest, (active, Instant::now()));
        }
        Ok(active)
    }

    /// Verifies a proof token with Waveform's credentials (`POST /v1/proofs/verify`).
    ///
    /// # Errors
    ///
    /// `Unavailable`/`Timeout` when Accounts cannot answer; an invalid proof is
    /// `Ok(ProofVerification::Invalid)`.
    pub async fn verify_proof(&self, token: &str) -> Result<ProofVerification, AccountsError> {
        self.bounded(self.app().verify_proof(token))
            .await?
            .map_err(|error| {
                tracing::warn!(
                    code = error.code(),
                    "proof verification failed at Silicon Accounts"
                );
                AccountsError::Unavailable
            })
    }

    fn spend_lookup(&self, purpose: LookupPurpose) -> Result<(), AccountsError> {
        let mut budget = self
            .lookups
            .lock()
            .map_err(|_| AccountsError::Unavailable)?;
        if budget.window_started.elapsed() >= Duration::from_secs(60) {
            budget.window_started = Instant::now();
            budget.used = 0;
            budget.selector = 0;
            budget.sweep = 0;
        }
        let share = match purpose {
            LookupPurpose::Authorization => None,
            LookupPurpose::Selector => Some((budget.selector, SELECTOR_LOOKUPS_PER_MINUTE)),
            LookupPurpose::Sweep => Some((budget.sweep, SWEEP_LOOKUPS_PER_MINUTE)),
        };
        if budget.used >= LOOKUPS_PER_MINUTE || share.is_some_and(|(used, limit)| used >= limit) {
            tracing::warn!(
                ?purpose,
                "Silicon Accounts lookup budget exhausted for this minute"
            );
            return Err(AccountsError::Unavailable);
        }
        budget.used += 1;
        match purpose {
            LookupPurpose::Authorization => {}
            LookupPurpose::Selector => budget.selector += 1,
            LookupPurpose::Sweep => budget.sweep += 1,
        }
        Ok(())
    }

    /// `GET /v1/accounts/{uuid}`.
    ///
    /// # Errors
    ///
    /// `Unavailable` (including an exhausted lookup budget) or `Timeout`.
    pub async fn lookup(
        &self,
        uuid: &str,
        purpose: LookupPurpose,
    ) -> Result<Lookup, AccountsError> {
        self.spend_lookup(purpose)?;
        found(self.bounded(self.app().lookup(uuid)).await?)
    }

    /// `GET /v1/accounts/by-id/{id}` (current ids only).
    ///
    /// # Errors
    ///
    /// `Unavailable` (including an exhausted lookup budget) or `Timeout`.
    pub async fn lookup_by_id(
        &self,
        id: &str,
        purpose: LookupPurpose,
    ) -> Result<Lookup, AccountsError> {
        self.spend_lookup(purpose)?;
        found(self.bounded(self.app().lookup_by_id(id)).await?)
    }

    /// Issues a User verification proof for `receiving_app` from the account's
    /// current Waveform access token.
    ///
    /// # Errors
    ///
    /// [`ProofError`] by category; the subject token is never logged.
    pub async fn issue_user_verification(
        &self,
        subject_token: &str,
        receiving_app: &str,
        scopes: &[&str],
        idempotency_key: &str,
    ) -> Result<IssuedProof, ProofError> {
        let input = IssueUserVerification {
            subject_token: subject_token.to_owned(),
            receiving_app: receiving_app.to_owned(),
            scopes: scopes.iter().map(|scope| (*scope).to_owned()).collect(),
            access_ttl_seconds: Some(1_800),
        };
        match tokio::time::timeout(
            self.timeout,
            self.app()
                .issue_user_verification(&input, Some(idempotency_key)),
        )
        .await
        {
            Err(_) => Err(ProofError::Timeout),
            Ok(Ok(proof)) => Ok(proof),
            Ok(Err(error)) => Err(proof_failure(&error)),
        }
    }

    /// Rotates a proof refresh token (`POST /v1/proofs/refresh`) with an
    /// idempotency key, so a retry after a lost answer gets the same tokens.
    ///
    /// # Errors
    ///
    /// [`ProofError`] by category.
    pub async fn refresh_proof(
        &self,
        refresh_token: &str,
        idempotency_key: &str,
    ) -> Result<IssuedProof, ProofError> {
        let mut url = self.api_url.clone();
        url.set_path("/v1/proofs/refresh");
        let response = self
            .http
            .post(url)
            .basic_auth(&self.app_id, Some(self.app_secret.expose_secret()))
            .header("idempotency-key", idempotency_key)
            .header(TELEMETRY_HEADER, "off")
            .json(&serde_json::json!({
                "proof_refresh_token": refresh_token,
                "access_ttl_seconds": 1_800,
            }))
            .send()
            .await
            .map_err(|error| {
                if error.is_timeout() {
                    ProofError::Timeout
                } else {
                    ProofError::Unavailable
                }
            })?;
        let status = response.status();
        if status.is_success() {
            return response
                .json::<IssuedProof>()
                .await
                .map_err(|_| ProofError::Unavailable);
        }
        if status.is_client_error() && status.as_u16() != 429 && status.as_u16() != 401 {
            let body = response
                .json::<serde_json::Value>()
                .await
                .unwrap_or_default();
            return Err(ProofError::Refused {
                reason: refusal_reason(&body["error"]["details"], &body["error"]["code"]),
            });
        }
        Err(ProofError::Unavailable)
    }

    /// Revokes a proof Waveform issued (`POST /v1/proofs/revoke`). Revoking an
    /// already revoked or unknown proof is not an error.
    ///
    /// # Errors
    ///
    /// `Unavailable`/`Timeout` when Accounts cannot answer.
    pub async fn revoke_proof(&self, proof_id: &str) -> Result<(), AccountsError> {
        match self
            .bounded(self.app().revoke_proof(&ProofRef::Id(proof_id.to_owned())))
            .await?
        {
            Ok(()) => Ok(()),
            Err(error) if error.is_not_found() => Ok(()),
            Err(_) => Err(AccountsError::Unavailable),
        }
    }
}

fn found(answer: Result<AccountSummary, ClientError>) -> Result<Lookup, AccountsError> {
    match answer {
        Ok(account) if account.status == "deleted" => Ok(Lookup::Deleted),
        Ok(account) => Ok(Lookup::Found(Box::new(account))),
        // Silicon Accounts keeps a deleted account's uuid forever and answers this code for it.
        Err(error) if error.is_code("account_deleted") => Ok(Lookup::Deleted),
        // A malformed id or uuid (`invalid_id`, `invalid_uuid`, e.g. too long) can belong to no
        // account: the caller answers 404 naming it, not "Silicon Accounts is unavailable".
        Err(error)
            if error.is_not_found()
                || error.is_code("invalid_id")
                || error.is_code("invalid_uuid") =>
        {
            Ok(Lookup::NotFound)
        }
        Err(error) => {
            tracing::warn!(
                code = error.code(),
                "account lookup failed at Silicon Accounts"
            );
            Err(AccountsError::Unavailable)
        }
    }
}

fn proof_failure(error: &ClientError) -> ProofError {
    if error.is_transport() {
        return ProofError::Unavailable;
    }
    match error.status() {
        Some(status) if (400..500).contains(&status) && status != 429 && status != 401 => {
            ProofError::Refused {
                reason: refusal_reason(
                    error.details().unwrap_or(&serde_json::Value::Null),
                    &serde_json::Value::String(error.code().to_owned()),
                ),
            }
        }
        _ => ProofError::Unavailable,
    }
}

/// `details.reason` when Accounts gives one, else the error code; bounded, never a token.
fn refusal_reason(details: &serde_json::Value, code: &serde_json::Value) -> Option<String> {
    details["reason"]
        .as_str()
        .or_else(|| code.as_str())
        .filter(|reason| {
            !reason.is_empty()
                && reason.len() <= 64
                && reason
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte == b'_')
        })
        .map(str::to_owned)
}

fn token_failure(error: &ClientError) -> AccountsError {
    let failure = match error {
        ClientError::Token(TokenError::Expired { .. }) => AuthFailure::TokenExpired,
        ClientError::Token(TokenError::WrongAudience { .. }) => AuthFailure::WrongAudience,
        ClientError::Token(TokenError::WrongIssuer { .. }) => AuthFailure::WrongIssuer,
        ClientError::Token(TokenError::UnknownKey { .. }) => AuthFailure::UnknownSigningKey,
        _ => AuthFailure::InvalidToken,
    };
    AccountsError::Rejected(failure)
}

#[cfg(test)]
#[path = "accounts_tests.rs"]
mod tests;
