//! Which backends the CLI calls. Each address comes from, in this order: its flag, its
//! environment variable, the setting saved with `waveform config`, the default in
//! `silicon_waveform_client`.

use silicon_waveform_client::{
    Auth, Client, DEFAULT_ACCOUNTS_BACKEND_URL, DEFAULT_ACCOUNTS_URL, DEFAULT_API_URL,
    signin::SignIn,
};

use crate::args::Args;
use crate::home;
use crate::output::CliResult;
use crate::session::normalize_url;

/// One backend whose address can be changed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Backend {
    Waveform,
    Accounts,
}

impl Backend {
    /// The saved setting's name, which is also the flag without its dashes.
    pub const fn setting(self) -> &'static str {
        match self {
            Self::Waveform => "waveform-backend-url",
            Self::Accounts => "accounts-backend-url",
        }
    }

    pub const fn variable(self) -> &'static str {
        match self {
            Self::Waveform => "SILICON_WAVEFORM_BACKEND_URL",
            Self::Accounts => "SILICON_ACCOUNTS_BACKEND_URL",
        }
    }

    pub const fn default_url(self) -> &'static str {
        match self {
            Self::Waveform => DEFAULT_API_URL,
            Self::Accounts => DEFAULT_ACCOUNTS_BACKEND_URL,
        }
    }

    /// The address in the environment, when there is one.
    pub fn environment_value(self) -> Option<String> {
        std::env::var(self.variable())
            .ok()
            .filter(|value| !value.trim().is_empty())
    }

    fn resolve(self, flag: Option<&str>) -> String {
        flag.map(str::to_owned)
            .or_else(|| self.environment_value())
            .or_else(|| home::saved_setting(self.setting()))
            .unwrap_or_else(|| self.default_url().to_owned())
    }

    /// Checks an address before it is saved: https, or http for this machine only.
    ///
    /// # Errors
    /// What is wrong with it.
    pub fn check(self, url: &str) -> CliResult<String> {
        match self {
            Self::Waveform => drop(Client::new(url, Auth::Anonymous)?),
            Self::Accounts => drop(SignIn::new(url)?),
        }
        Ok(normalize_url(url))
    }
}

/// The backends one command calls.
#[derive(Clone, Debug)]
pub struct Addresses {
    pub waveform: String,
    pub accounts: String,
}

impl Addresses {
    pub fn of(args: &Args) -> Self {
        Self {
            waveform: Backend::Waveform.resolve(args.waveform_backend_url.as_deref()),
            accounts: Backend::Accounts.resolve(args.accounts_backend_url.as_deref()),
        }
    }
}

/// The Silicon Accounts address a person knows, for a backend: the public Silicon Accounts has
/// its pages at an address of their own; another one is named by the address it was given.
///
/// Sign-ins are saved under this name. Up to 0.7 the public Silicon Accounts was called at its
/// pages' address, so those sign-ins are found and go on working, also next to an older CLI.
pub fn accounts_name(backend: &str) -> String {
    let backend = normalize_url(backend);
    if backend == DEFAULT_ACCOUNTS_BACKEND_URL {
        DEFAULT_ACCOUNTS_URL.to_owned()
    } else {
        backend
    }
}

/// What to tell someone whose only saved sign-in belongs to another Silicon Accounts.
pub fn signed_in_elsewhere(other: &str) -> String {
    let backend = if other == DEFAULT_ACCOUNTS_URL {
        DEFAULT_ACCOUNTS_BACKEND_URL
    } else {
        other
    };
    format!(
        " This profile is signed in at {other} instead; pass --accounts-backend-url {backend} (or SILICON_ACCOUNTS_BACKEND_URL) to use it."
    )
}
