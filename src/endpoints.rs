//! Every teamofsilicons.com address the Waveform backend calls or hands out.
//!
//! The name says what is behind it: `backend.<app>` is an app's backend, `<app>` alone is pages
//! that a person opens. These are defaults; each one an operator may want to change has an
//! environment variable (`src/config.rs`, `docs/configuration.md`).

/// Waveform's own backend, which clients call and held audio is served from.
pub const WAVEFORM_BACKEND: &str = "https://backend.waveform.teamofsilicons.com";
/// Silicon Accounts' backend: tokens, proofs, account lookups and signing keys.
pub const ACCOUNTS_BACKEND: &str = "https://backend.accounts.teamofsilicons.com";
/// Silicon Accounts' pages. It is also the `iss` of every token the public Silicon Accounts
/// issues: a name to compare, never an address derived from [`ACCOUNTS_BACKEND`].
pub const ACCOUNTS_PAGES: &str = "https://accounts.teamofsilicons.com";
/// Silicon Briefcase's backend: reading and storing audio.
pub const BRIEFCASE_BACKEND: &str = "https://backend.briefcase.teamofsilicons.com";
/// Silicon Briefcase's pages. Permanent file links live here; Waveform reads the file itself
/// through [`BRIEFCASE_BACKEND`].
pub const BRIEFCASE_PAGES: &str = "https://briefcase.teamofsilicons.com";
/// Waveform's documentation.
pub const DOCS: &str = "https://docs.waveform.teamofsilicons.com";
