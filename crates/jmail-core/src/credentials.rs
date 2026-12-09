//! Credential resolution: turn an account into a password or OAuth2 bearer.
//!
//! Local accounts use the system keyring for passwords or OAuth refresh tokens.
//! Linux accounts imported from GNOME Online Accounts resolve through its daemon.

use crate::account::{Account, AuthKind};
use crate::cache::Db;
use crate::error::{Error, Result};
use crate::secrets;

/// A resolved secret for authenticating one connection.
#[derive(Clone)]
pub enum Credential {
    /// Username + password (IMAP `LOGIN`, SASL `PLAIN`/`LOGIN`).
    Password(String),
    /// OAuth2 access token, used with SASL `XOAUTH2`.
    Bearer {
        token: String,
        /// Remaining validity in seconds, when the issuer reports it.
        expires_in: Option<i64>,
    },
}

impl std::fmt::Debug for Credential {
    fn fmt(&self, output: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        output.write_str(match self {
            Self::Password(_) => "Password([redacted])",
            Self::Bearer { .. } => "Bearer([redacted])",
        })
    }
}

impl From<&str> for Credential {
    fn from(value: &str) -> Self {
        Self::Password(value.to_string())
    }
}

impl From<String> for Credential {
    fn from(value: String) -> Self {
        Self::Password(value)
    }
}

impl From<&String> for Credential {
    fn from(value: &String) -> Self {
        Self::Password(value.clone())
    }
}

/// Which service a credential is being resolved for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    Imap,
    Smtp,
}

#[cfg(target_os = "linux")]
impl Purpose {
    /// The GOA password identifier for this service (for `PasswordBased`).
    pub(crate) fn goa_password_id(self) -> &'static str {
        match self {
            Self::Imap => "imap-password",
            Self::Smtp => "smtp-password",
        }
    }
}

/// Resolve the credential for an account and service.
pub async fn for_account(db: &Db, account: &Account, _purpose: Purpose) -> Result<Credential> {
    #[cfg(target_os = "linux")]
    if let Some(object_path) = &account.goa_object_path {
        return crate::goa::credential(object_path, account, _purpose).await;
    }
    match account.auth {
        AuthKind::Password => {
            let password = secrets::load_password(db, account.id)
                .await?
                .ok_or(Error::Authentication(account.id.0))?;
            Ok(Credential::Password(password))
        }
        AuthKind::OAuth2 => crate::oauth::refresh(account).await,
    }
}
