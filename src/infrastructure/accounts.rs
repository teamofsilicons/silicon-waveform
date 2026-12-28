//! Silicon Accounts gateway: local access-token verification against a cached
//! key set, proof verification and issuance, introspection and account lookups.
//!
//! Every call goes through `silicon-accounts-client`, except proof refresh:
//! version 0.10.0 cannot attach an `Idempotency-Key` to `POST /v1/proofs/refresh`,
//! and a retried refresh must return the same rotated tokens, so that one call is
//! made directly with Waveform's app credentials.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

use secrecy::{ExposeSecret as _, SecretString};
use sha2::{Digest as _, Sha256};
use silicon_accounts_client::{
    AccountSummary, AccountsClient, AppClient, Claims, Error as ClientError, IssueUserVerification,
    IssuedProof, Jwks, ProofRef, ProofVerification, TokenError, VerifyOptions,
};
use tokio::sync::RwLock;

use crate::{
    application::ports::AccountsError,
    config::AccountsSettings,
    domain::auth::AuthFailure,
    infrastructure::shared_limits::{Limit, SharedLimits},
};

const USER_AGENT: &str = concat!("silicon-waveform/", env!("CARGO_PKG_VERSION"));
/// Sent as `off` on the call Waveform makes itself, as `silicon-accounts-client` does on every
/// call: Waveform records no telemetry and asks Silicon Accounts to record none.
const TELEMETRY_HEADER: &str = "X-Accounts-Telemetry";
/// Keys are re-read at least this often even when every `kid` is known.
const JWKS_MAX_AGE: Duration = Duration::from_secs(3_600);
/// An unknown `kid` triggers at most one refetch per this interval.
const JWKS_REFETCH_INTERVAL: Duration = Duration::from_secs(30);
/// While Silicon Accounts does not answer, it is asked for its keys at most once per this interval,
/// so that requests do not line up behind one another's timeouts.
const JWKS_RETRY_INTERVAL: Duration = Duration::from_secs(2);
/// Introspection answers are reused this long (revocation visible within 30 s).
const INTROSPECTION_TTL: Duration = Duration::from_secs(30);
const INTROSPECTION_CACHE_LIMIT: usize = 10_000;
/// A request waits at most this long to hear whether its sign-in ended.
const SIGN_IN_CHECK_WAIT: Duration = Duration::from_secs(2);
/// After Silicon Accounts did not say so in time, one request per copy asks again this often.
const SIGN_IN_CHECK_RETRY: Duration = Duration::from_secs(30);
/// Photos people uploaded to Silicon Accounts.
const PHOTO_PATH: &str = "/v1/photos/";
/// Profile-photo links persisted before Silicon Accounts moved to its backend origin.
const LEGACY_PHOTO_PATH: &str = "/v1/photos/";
/// Accounts allows 600 lookups per minute per app; all copies of Waveform together use at most half.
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
    /// Last fetch that failed (rate-limited too).
    last_failed: Option<Instant>,
}

/// Shared, cheap-to-clone handle to Silicon Accounts for Waveform's app.
pub struct AccountsGateway {
    client: AccountsClient,
    http: reqwest::Client,
    api_url: url::Url,
    app_id: String,
    app_secret: SecretString,
    timeout: Duration,
    /// Who issues the tokens, as Silicon Accounts named itself with the first key set.
    issuer: OnceLock<String>,
    jwks: RwLock<JwksState>,
    introspections: Mutex<HashMap<[u8; 32], (bool, Instant)>>,
    /// Since when Silicon Accounts does not say whether a sign-in ended.
    sign_ins_unanswered: Mutex<Option<Instant>>,
    limits: SharedLimits,
}

impl std::fmt::Debug for AccountsGateway {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AccountsGateway")
            .field("api_url", &self.api_url.as_str())
            .field("app_id", &self.app_id)
            .field("issuer", &self.issuer.get())
            .finish_non_exhaustive()
    }
}

impl AccountsGateway {
    /// Builds the gateway from validated settings. Lookups are counted in `limits`.
    ///
    /// # Errors
    ///
    /// Returns a redacted reason when the client cannot be constructed.
    pub fn new(settings: &AccountsSettings, limits: SharedLimits) -> Result<Self, &'static str> {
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
            app_id: settings.app_id.clone(),
            app_secret: settings.app_secret.clone(),
            timeout: settings.timeout,
            issuer: OnceLock::new(),
            jwks: RwLock::new(JwksState::default()),
            introspections: Mutex::new(HashMap::new()),
            sign_ins_unanswered: Mutex::new(None),
            limits,
        })
    }

    /// Waveform's own app id.
    #[must_use]
    pub fn app_id(&self) -> &str {
        &self.app_id
    }

    /// The public address of Silicon Accounts, which its tokens name as their issuer. Silicon
    /// Accounts says it itself; until it did, no token can be checked, but the program runs.
    ///
    /// # Errors
    ///
    /// `Unavailable` while Silicon Accounts has not answered yet.
    pub async fn issuer(&self) -> Result<&str, AccountsError> {
        self.key_set(false).await?;
        self.issuer
            .get()
            .map(String::as_str)
            .ok_or(AccountsError::Unavailable)
    }

    /// Asks until Silicon Accounts named its issuer and keys, so that the first request need not
    /// wait for them.
    pub async fn learn_keys(&self) {
        while self.key_set(false).await.is_err() {
            tokio::time::sleep(JWKS_RETRY_INTERVAL).await;
        }
    }

    /// Where a profile photo is loaded from. Links saved before photos moved to the backend's
    /// address name the pages' address; they are shown with the new one and stay saved as they are.
    #[must_use]
    pub fn photo_address(&self, saved: String) -> String {
        let Some(pages) = self.issuer.get() else {
            return saved;
        };
        match saved.strip_prefix(pages.as_str()).and_then(|rest| {
            rest.strip_prefix(PHOTO_PATH)
                .or_else(|| rest.strip_prefix(LEGACY_PHOTO_PATH))
        }) {
            Some(photo) => format!("{}{PHOTO_PATH}{photo}", self.api_url.as_str().trim_end_matches('/')),
            None => saved,
        }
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
        if state
            .last_failed
            .is_some_and(|failed| failed.elapsed() < JWKS_RETRY_INTERVAL)
        {
            return state.keys.clone().ok_or(AccountsError::Unavailable);
        }
        if unknown_kid {
            state.last_forced = Some(Instant::now());
        }
        // The answer also names the issuer (from `/.well-known/openid-configuration`).
        match tokio::time::timeout(self.timeout, self.client.jwks()).await {
            Ok(Ok(keys)) => {
                if let Some(issuer) = &keys.issuer {
                    self.issuer.get_or_init(|| issuer.clone());
                }
                let keys = Arc::new(keys);
                state.keys = Some(keys.clone());
                state.fetched_at = Some(Instant::now());
                state.last_failed = None;
                Ok(keys)
            }
            failure => {
                state.last_failed = Some(Instant::now());
                if let Ok(Err(error)) = failure {
                    tracing::warn!(
                        code = error.code(),
                        "could not fetch the Silicon Accounts signing keys"
                    );
                } else {
                    tracing::warn!("fetching the Silicon Accounts signing keys took too long");
                }
                // A stale key set still verifies tokens signed by known keys.
                state.keys.clone().ok_or(AccountsError::Unavailable)
            }
        }
    }

    /// Verifies a Waveform access token locally: `EdDSA` signature by a published
    /// key, `aud` = Waveform, `iss` = the issuer those keys belong to, `exp`/`nbf`.
    ///
    /// # Errors
    ///
    /// [`AccountsError::Rejected`] with the exact reason, or `Unavailable` when no
    /// key set could ever be fetched.
    pub async fn verify_access_token(&self, token: &str) -> Result<Claims, AccountsError> {
        let options = VerifyOptions::for_app(&self.app_id);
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
    /// Answers are cached for 30 seconds per token, in each copy for itself. A sign-out or a
    /// deletion that arrives by webhook does not wait for that: it is in the database, which
    /// every copy reads before it asks here.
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

    /// Whether Silicon Accounts says that the sign-in behind a token ended, at most 30 seconds ago.
    /// The messages of Silicon Accounts are not enough: they can come late, and the one about a
    /// single sign-in (`app_revoked`) does not name it. While Silicon Accounts does not answer, a
    /// token it did not call ended works on until a message comes or the token expires.
    pub async fn sign_in_ended(&self, token: &str) -> bool {
        if self.may_ask_about_sign_ins() {
            let answer = tokio::time::timeout(SIGN_IN_CHECK_WAIT, self.introspect_active(token));
            let answer = answer.await.ok().and_then(Result::ok);
            if let Ok(mut unanswered) = self.sign_ins_unanswered.lock() {
                *unanswered = answer.is_none().then(Instant::now);
            }
            if let Some(active) = answer {
                return !active;
            }
            tracing::warn!("Silicon Accounts does not say whether sign-ins ended");
        }
        let digest: [u8; 32] = Sha256::digest(token.as_bytes()).into();
        self.introspections
            .lock()
            .is_ok_and(|cache| cache.get(&digest).is_some_and(|(active, _)| !active))
    }

    /// False while Silicon Accounts does not answer, except for one request now and then.
    fn may_ask_about_sign_ins(&self) -> bool {
        let Ok(mut unanswered) = self.sign_ins_unanswered.lock() else {
            return true;
        };
        match *unanswered {
            Some(since) if since.elapsed() < SIGN_IN_CHECK_RETRY => false,
            Some(_) => {
                *unanswered = Some(Instant::now());
                true
            }
            None => true,
        }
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

    /// Counts one lookup against the budget all copies share.
    async fn spend_lookup(&self, purpose: LookupPurpose) -> Result<(), AccountsError> {
        let minute = |name, most| Limit {
            name,
            most,
            window: Duration::from_secs(60),
        };
        let all = minute("accounts-lookups", LOOKUPS_PER_MINUTE);
        let allowed = match purpose {
            LookupPurpose::Authorization => self.limits.spend(&[all]).await,
            LookupPurpose::Selector => {
                let share = minute("accounts-lookups:selector", SELECTOR_LOOKUPS_PER_MINUTE);
                self.limits.spend(&[share, all]).await
            }
            LookupPurpose::Sweep => {
                let share = minute("accounts-lookups:sweep", SWEEP_LOOKUPS_PER_MINUTE);
                self.limits.spend(&[share, all]).await
            }
        }
        .map_err(|_| AccountsError::Unavailable)?;
        if !allowed {
            tracing::warn!(
                ?purpose,
                "Silicon Accounts lookup budget exhausted for this minute"
            );
            return Err(AccountsError::Unavailable);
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
        self.spend_lookup(purpose).await?;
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
        self.spend_lookup(purpose).await?;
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
