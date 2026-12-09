//! Credential storage: the system keyring with a dev-only plaintext fallback.
//!
//! Passwords live in the Secret Service via the `keyring` crate. Setting
//! `JMAIL_DEV_PLAINTEXT=1` (e.g. when no keyring daemon is available in a
//! sandbox) stores passwords in the local cache database instead, loudly.
//!
//! Keyring backends are blocking. On Linux they go through Secret Service and
//! zbus, whose blocking API starts its own Tokio runtime; doing that from
//! inside the UI's Tokio runtime panics with "Cannot start a runtime from
//! within a runtime". The public entry points are therefore async and run the
//! blocking work on Tokio's blocking pool.

use crate::account::AccountId;
use crate::cache::Db;
use crate::error::{Error, Result};

const SERVICE: &str = "tech.jptr.jmail";
const DEV_PLAINTEXT_ENV: &str = "JMAIL_DEV_PLAINTEXT";

fn key(account: AccountId) -> String {
    format!("imap:{}", account.0)
}

fn dev_fallback() -> bool {
    std::env::var(DEV_PLAINTEXT_ENV)
        .map(|value| value == "1")
        .unwrap_or(false)
}

fn entry(account: AccountId) -> Result<keyring::Entry> {
    keyring::Entry::new(SERVICE, &key(account)).map_err(|error| {
        Error::Config(format!("keyring unavailable: {error} (set {DEV_PLAINTEXT_ENV}=1 to store passwords in the local database instead)"))
    })
}

fn oauth_entry(account: AccountId) -> Result<keyring::Entry> {
    keyring::Entry::new(SERVICE, &format!("oauth:{}", account.0))
        .map_err(|error| Error::Config(format!("Could not open OAuth credential storage: {error}")))
}

/// Run a blocking credential operation off the async runtime.
async fn blocking<T, F>(work: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T> + Send + 'static,
{
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| Error::Config(format!("credential task failed: {error}")))?
}

/// Store the IMAP password for an account.
pub async fn store_password(db: &Db, account: AccountId, password: &str) -> Result<()> {
    let db = db.clone();
    let password = password.to_owned();
    blocking(move || store_password_now(&db, account, &password)).await
}

fn store_password_now(db: &Db, account: AccountId, password: &str) -> Result<()> {
    if dev_fallback() {
        tracing::warn!("STORING PASSWORD IN PLAINTEXT (dev fallback via {DEV_PLAINTEXT_ENV}=1)");
        return db.set_secret(&key(account), password);
    }
    entry(account)?
        .set_password(password)
        .map_err(|error| Error::Config(format!("could not store password in keyring: {error}")))
}

/// Load the IMAP password for an account, if stored.
pub async fn load_password(db: &Db, account: AccountId) -> Result<Option<String>> {
    let db = db.clone();
    blocking(move || load_password_now(&db, account)).await
}

fn load_password_now(db: &Db, account: AccountId) -> Result<Option<String>> {
    if dev_fallback() {
        return db.get_secret(&key(account));
    }
    match entry(account)?.get_password() {
        Ok(password) => Ok(Some(password)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(error) => Err(Error::Config(format!(
            "could not read password from keyring: {error}"
        ))),
    }
}

/// Delete the stored password for an account.
pub async fn delete_password(db: &Db, account: AccountId) -> Result<()> {
    let db = db.clone();
    blocking(move || delete_password_now(&db, account)).await
}

fn delete_password_now(db: &Db, account: AccountId) -> Result<()> {
    if dev_fallback() {
        return db.delete_secret(&key(account));
    }
    match entry(account)?.delete_credential() {
        Ok(()) => Ok(()),
        Err(keyring::Error::NoEntry) => Ok(()),
        Err(error) => Err(Error::Config(format!(
            "could not delete password from keyring: {error}"
        ))),
    }
}

pub async fn store_refresh_token(account: AccountId, token: &str) -> Result<()> {
    let token = token.to_owned();
    blocking(move || store_refresh_token_now(account, &token)).await
}

fn store_refresh_token_now(account: AccountId, token: &str) -> Result<()> {
    oauth_entry(account)?
        .set_password(token)
        .map_err(|error| Error::Config(format!("Could not store OAuth credential: {error}")))
}

pub async fn load_refresh_token(account: AccountId) -> Result<Option<String>> {
    blocking(move || load_refresh_token_now(account)).await
}

fn load_refresh_token_now(account: AccountId) -> Result<Option<String>> {
    match oauth_entry(account)?.get_password() {
        Ok(token) => Ok(Some(token)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(error) => Err(Error::Config(format!(
            "Could not read OAuth credential: {error}"
        ))),
    }
}

pub async fn delete_refresh_token(account: AccountId) -> Result<()> {
    blocking(move || delete_refresh_token_now(account)).await
}

fn delete_refresh_token_now(account: AccountId) -> Result<()> {
    match oauth_entry(account)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(error) => Err(Error::Config(format!(
            "Could not remove OAuth credential: {error}"
        ))),
    }
}
