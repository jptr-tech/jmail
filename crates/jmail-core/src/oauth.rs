//! Desktop browser OAuth for the IMAP and SMTP XOAUTH2 providers.

use std::path::{Path, PathBuf};
use std::time::Duration;

use oauth2::{CsrfToken, PkceCodeChallenge};
use reqwest::{Client, Url};
use serde::Deserialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::{Account, Credential, Error, Provider, Result, Security};

struct Profile {
    id: String,
    secret: Option<String>,
    authorize: &'static str,
    token: &'static str,
    scope: &'static str,
}

impl Profile {
    fn new(account: &Account) -> Result<Self> {
        // An access token may only be passed to the registered provider's TLS servers.
        let (client_env, authorize, token, scope) = match account.provider {
            Provider::Google if account.imap_host == "imap.gmail.com"
                && account.smtp_host == "smtp.gmail.com" => (
                    "JMAIL_GOOGLE_CLIENT_ID",
                    "https://accounts.google.com/o/oauth2/v2/auth",
                    "https://oauth2.googleapis.com/token",
                    "https://mail.google.com/",
                ),
            Provider::Microsoft if account.imap_host == "outlook.office365.com"
                && matches!(account.smtp_host.as_str(), "smtp.office365.com" | "smtp-mail.outlook.com") => (
                    "JMAIL_MICROSOFT_CLIENT_ID",
                    "https://login.microsoftonline.com/common/oauth2/v2.0/authorize",
                    "https://login.microsoftonline.com/common/oauth2/v2.0/token",
                    "https://outlook.office.com/IMAP.AccessAsUser.All https://outlook.office.com/SMTP.Send offline_access",
                ),
            _ => return Err(Error::Config("This OAuth provider or server configuration is unsupported.".into())),
        };
        if account.accept_invalid_certs
            || account.imap_security == Security::None
            || account.smtp_security == Security::None
        {
            return Err(Error::Config(
                "OAuth requires TLS with certificate validation.".into(),
            ));
        }
        let client = oauth_client(account.provider, client_env)?;
        Ok(Self {
            id: client.id,
            secret: client.secret,
            authorize,
            token,
            scope,
        })
    }

    async fn exchange(&self, mut form: Vec<(&str, &str)>) -> Result<Token> {
        form.push(("client_id", &self.id));
        if let Some(secret) = &self.secret {
            form.push(("client_secret", secret));
        }
        let client = Client::builder()
            .timeout(Duration::from_secs(20))
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| Error::Network("Could not initialize OAuth HTTPS.".into()))?;
        let response = client
            .post(self.token)
            .form(&form)
            .send()
            .await
            .map_err(|_| Error::Network("Could not reach the OAuth token service.".into()))?;
        if !response.status().is_success() {
            return Err(Error::Config(format!(
                "The provider rejected the OAuth token request (HTTP {}). Sign in again or check the OAuth registration.",
                response.status()
            )));
        }
        response
            .json()
            .await
            .map_err(|_| Error::Config("Invalid response from the OAuth token service.".into()))
    }
}

#[derive(Deserialize)]
struct Token {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: Option<i64>,
}

/// OAuth client credentials: the public client ID and, when the provider still
/// takes one, the (non-confidential for desktop apps) client secret.
struct OAuthClient {
    id: String,
    secret: Option<String>,
}

/// Jmail's registered Google desktop OAuth client. Google treats the client
/// secret for installed apps as public, so it is embedded in the binary.
const EMBEDDED_GOOGLE_OAUTH_CLIENT: &str = include_str!("google-oauth-client.json");

fn embedded_google_oauth_client() -> OAuthClient {
    parse_oauth_client(EMBEDDED_GOOGLE_OAUTH_CLIENT)
        .expect("embedded Google OAuth client is invalid")
}

/// Jmail's registered Microsoft public client (desktop app, no secret).
const EMBEDDED_MICROSOFT_CLIENT_ID: &str = "a2cc2c8a-3e78-4e80-af8e-18985929a936";

fn embedded_microsoft_oauth_client() -> OAuthClient {
    OAuthClient {
        id: EMBEDDED_MICROSOFT_CLIENT_ID.to_owned(),
        secret: None,
    }
}

/// Resolve the OAuth client, preferring explicit environment variables, then a
/// user-supplied Google desktop client JSON, then values compiled into the
/// binary at build time, and finally the embedded Google and Microsoft clients.
fn oauth_client(provider: Provider, client_env: &str) -> Result<OAuthClient> {
    if let Some(id) = std::env::var(client_env)
        .ok()
        .filter(|value| !value.trim().is_empty())
    {
        let secret = if provider == Provider::Google {
            std::env::var("JMAIL_GOOGLE_CLIENT_SECRET")
                .ok()
                .filter(|value| !value.trim().is_empty())
        } else {
            None
        };
        return Ok(OAuthClient { id, secret });
    }

    if provider == Provider::Google {
        if let Some(client) = google_oauth_json()? {
            return Ok(client);
        }
        if let Some(id) = option_env!("JMAIL_GOOGLE_CLIENT_ID")
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            let secret = option_env!("JMAIL_GOOGLE_CLIENT_SECRET")
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned);
            return Ok(OAuthClient {
                id: id.to_owned(),
                secret,
            });
        }
        return Ok(embedded_google_oauth_client());
    }

    if let Some(id) = option_env!("JMAIL_MICROSOFT_CLIENT_ID")
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        return Ok(OAuthClient {
            id: id.to_owned(),
            secret: None,
        });
    }
    Ok(embedded_microsoft_oauth_client())
}

/// Places a Google OAuth client JSON is looked for, in priority order.
fn google_oauth_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(path) = std::env::var_os("JMAIL_GOOGLE_OAUTH_JSON").filter(|path| !path.is_empty()) {
        paths.push(PathBuf::from(path));
    }
    if let Some(config) = std::env::var_os("XDG_CONFIG_HOME").filter(|path| !path.is_empty()) {
        paths.push(PathBuf::from(config).join("jmail/google-oauth.json"));
    }
    if let Some(home) = std::env::var_os("HOME") {
        paths.push(PathBuf::from(home).join(".config/jmail/google-oauth.json"));
    }
    paths
}

fn google_oauth_json() -> Result<Option<OAuthClient>> {
    for path in google_oauth_paths() {
        if path.is_file() {
            return read_oauth_client(&path).map(Some);
        }
    }
    Ok(None)
}

fn read_oauth_client(path: &Path) -> Result<OAuthClient> {
    warn_oauth_permissions(path);
    let contents = std::fs::read_to_string(path).map_err(|error| {
        Error::Config(format!(
            "Could not read OAuth client {}: {error}",
            path.display()
        ))
    })?;
    parse_oauth_client(&contents).map_err(|error| {
        Error::Config(format!("Invalid OAuth client {}: {error}", path.display()))
    })
}

fn parse_oauth_client(contents: &str) -> std::result::Result<OAuthClient, String> {
    let value: serde_json::Value =
        serde_json::from_str(contents).map_err(|error| format!("not valid JSON: {error}"))?;
    let installed = value.get("installed").unwrap_or(&value);
    let id = installed
        .get("client_id")
        .and_then(serde_json::Value::as_str)
        .filter(|id| !id.trim().is_empty())
        .ok_or_else(|| "missing installed.client_id".to_owned())?;
    let secret = installed
        .get("client_secret")
        .and_then(serde_json::Value::as_str)
        .filter(|secret| !secret.trim().is_empty())
        .map(str::to_owned);
    Ok(OAuthClient {
        id: id.to_owned(),
        secret,
    })
}

fn warn_oauth_permissions(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(metadata) = std::fs::metadata(path) {
            if metadata.permissions().mode() & 0o077 != 0 {
                tracing::warn!(
                    path = %path.display(),
                    "OAuth client file is readable by other users; run chmod 600 to restrict it"
                );
            }
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}


impl Token {
    fn credential(&self) -> Credential {
        Credential::Bearer {
            token: self.access_token.clone(),
            expires_in: self.expires_in,
        }
    }
}

pub async fn sign_in(account: &Account) -> Result<(Credential, String)> {
    let profile = Profile::new(account)?;
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .map_err(io_error)?;
    let port = listener.local_addr().map_err(io_error)?.port();
    let host = if account.provider == Provider::Microsoft {
        "localhost"
    } else {
        "127.0.0.1"
    };
    let redirect = format!("http://{host}:{port}/");
    let state = CsrfToken::new_random();
    let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();

    let mut url = Url::parse(profile.authorize).expect("constant OAuth URL");
    {
        let mut query = url.query_pairs_mut();
        query.extend_pairs([
            ("client_id", profile.id.as_str()),
            ("response_type", "code"),
            ("redirect_uri", redirect.as_str()),
            ("scope", profile.scope),
            ("state", state.secret()),
            ("code_challenge", challenge.as_str()),
            ("code_challenge_method", "S256"),
            ("login_hint", account.email.as_str()),
        ]);
        if account.provider == Provider::Google {
            query
                .append_pair("access_type", "offline")
                .append_pair("prompt", "consent");
        }
    }
    open::that_detached(url.as_str())
        .map_err(|_| Error::Config("Could not open the browser for sign-in.".into()))?;
    let code = tokio::time::timeout(Duration::from_secs(180), callback(listener, state.secret()))
        .await
        .map_err(|_| Error::Config("Browser sign-in timed out.".into()))??;
    let token = profile
        .exchange(vec![
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("redirect_uri", &redirect),
            ("code_verifier", verifier.secret()),
        ])
        .await?;
    let credential = token.credential();
    let refresh = token.refresh_token.ok_or_else(|| {
        Error::Config(
            "The provider did not grant offline access. Sign in and allow offline access.".into(),
        )
    })?;
    Ok((credential, refresh))
}

async fn callback(listener: TcpListener, expected_state: &str) -> Result<String> {
    loop {
        let (mut stream, _) = listener.accept().await.map_err(io_error)?;
        let request = tokio::time::timeout(Duration::from_secs(2), async {
            let mut request = Vec::new();
            let mut chunk = [0; 1024];
            while request.len() < 8192 {
                let count = stream.read(&mut chunk).await?;
                if count == 0 {
                    break;
                }
                request.extend_from_slice(&chunk[..count]);
                if request.windows(4).any(|bytes| bytes == b"\r\n\r\n") {
                    break;
                }
            }
            Ok::<_, std::io::Error>(request)
        })
        .await;
        let Ok(Ok(request)) = request else { continue };
        let target = std::str::from_utf8(&request).ok().and_then(|request| {
            let mut parts = request.lines().next()?.split_whitespace();
            (parts.next()? == "GET").then(|| parts.next()).flatten()
        });
        let params = target
            .filter(|target| target.starts_with("/?"))
            .and_then(|target| Url::parse(&format!("http://localhost{target}")).ok());
        let validated = params.filter(|url| {
            url.query_pairs()
                .any(|(name, value)| name == "state" && value == expected_state)
        });
        let code = validated.as_ref().and_then(|url| {
            url.query_pairs()
                .find(|(name, _)| name == "code")
                .map(|(_, value)| value.into_owned())
        });
        let (status, body) = if code.is_some() {
            (
                "200 OK",
                "Authorization received. Return to JMail to finish setting up your account.",
            )
        } else {
            (
                "400 Bad Request",
                "Authorization could not be completed. Return to JMail.",
            )
        };
        let response = format!("HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        let _ = stream.write_all(response.as_bytes()).await;
        if validated.is_some() {
            return code.ok_or_else(|| {
                Error::Config("Authorization was canceled or denied in the browser.".into())
            });
        }
    }
}

fn io_error(error: std::io::Error) -> Error {
    Error::Network(format!("OAuth browser callback: {error}"))
}

pub async fn refresh(account: &Account) -> Result<Credential> {
    // Refresh token rotation must finish before another connection refreshes the same account.
    static REFRESH: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _lock = REFRESH.lock().await;
    let profile = Profile::new(account)?;
    let refresh = crate::secrets::load_refresh_token(account.id)
        .await?
        .ok_or(Error::Authentication(account.id.0))?;
    let token = profile
        .exchange(vec![
            ("grant_type", "refresh_token"),
            ("refresh_token", &refresh),
        ])
        .await?;
    if let Some(rotated) = &token.refresh_token {
        if rotated != &refresh {
            crate::secrets::store_refresh_token(account.id, rotated).await?;
        }
    }
    Ok(token.credential())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpStream;

    #[tokio::test]
    async fn callback_ignores_codes_with_the_wrong_state() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(callback(listener, "state123"));
        for (state, code, status) in [("wrong", "fake", "400"), ("state123", "real", "200")] {
            let mut socket = TcpStream::connect(addr).await.unwrap();
            socket
                .write_all(
                    format!("GET /?state={state}&code={code} HTTP/1.1\r\nHost: localhost\r\n\r\n")
                        .as_bytes(),
                )
                .await
                .unwrap();
            let mut response = String::new();
            socket.read_to_string(&mut response).await.unwrap();
            assert!(response.starts_with(&format!("HTTP/1.1 {status}")));
        }
        assert_eq!(server.await.unwrap().unwrap(), "real");
    }

    #[test]
    fn parses_an_installed_oauth_client() {
        let client = parse_oauth_client(
            r#"{"installed":{"client_id":"id.apps.googleusercontent.com","client_secret":"GOCSPX-secret","redirect_uris":["http://localhost"]}}"#,
        )
        .unwrap();
        assert_eq!(client.id, "id.apps.googleusercontent.com");
        assert_eq!(client.secret.as_deref(), Some("GOCSPX-secret"));
    }

    #[test]
    fn accepts_an_oauth_client_without_a_secret() {
        let client = parse_oauth_client(r#"{"client_id":"id.apps.googleusercontent.com"}"#).unwrap();
        assert_eq!(client.id, "id.apps.googleusercontent.com");
        assert!(client.secret.is_none());
    }

    #[test]
    fn rejects_invalid_oauth_client_json() {
        assert!(parse_oauth_client("{installed:}").is_err());
        assert!(parse_oauth_client(r#"{"installed":{}}"#).is_err());
    }

    #[test]
    fn embedded_google_oauth_client_is_valid() {
        let client = embedded_google_oauth_client();
        assert!(client.id.ends_with(".apps.googleusercontent.com"));
        assert!(client.secret.as_deref().is_some_and(|secret| !secret.is_empty()));
    }

    #[test]
    fn embedded_microsoft_oauth_client_is_valid() {
        let client = embedded_microsoft_oauth_client();
        assert_eq!(client.id, "a2cc2c8a-3e78-4e80-af8e-18985929a936");
        assert!(client.secret.is_none());
    }
}
