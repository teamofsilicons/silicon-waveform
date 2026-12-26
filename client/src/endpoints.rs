//! Every teamofsilicons.com address this package and the `waveform` CLI use.
//!
//! The name says what is behind it: `backend.<app>` is an app's backend, `<app>` alone is pages
//! that a person opens. These are defaults: [`crate::Client::new`] and
//! [`crate::signin::SignIn::new`] take any address.

/// The production Waveform backend.
pub const DEFAULT_API_URL: &str = "https://backend.waveform.teamofsilicons.com";
/// The production Silicon Accounts backend: where [`crate::signin::SignIn`] signs in,
/// refreshes and signs out.
pub const DEFAULT_ACCOUNTS_BACKEND_URL: &str = "https://backend.accounts.teamofsilicons.com";
/// The production Silicon Accounts pages, and the issuer (`iss`) of its tokens. A person opens
/// this address; calls go to [`DEFAULT_ACCOUNTS_BACKEND_URL`].
pub const DEFAULT_ACCOUNTS_URL: &str = "https://accounts.teamofsilicons.com";
/// Waveform's documentation.
pub const DOCS_URL: &str = "https://docs.waveform.teamofsilicons.com";
