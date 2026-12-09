//! Desktop browser OAuth for the IMAP and SMTP XOAUTH2 providers.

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
        let id = std::env::var(client_env)
            .ok()
            .filter(|value| !value.trim().is_empty())
            .or_else(|| match account.provider {
                Provider::Google => option_env!("JMAIL_GOOGLE_CLIENT_ID").map(str::to_owned),
                _ => option_env!("JMAIL_MICROSOFT_CLIENT_ID").map(str::to_owned),
            })
            .ok_or_else(|| {
                Error::Config(format!(
                    "Set {client_env} to Jmail's registered desktop OAuth client ID."
                ))
            })?;
        let secret = if account.provider == Provider::Google {
            std::env::var("JMAIL_GOOGLE_CLIENT_SECRET")
                .ok()
                .or_else(|| option_env!("JMAIL_GOOGLE_CLIENT_SECRET").map(str::to_owned))
        } else {
            None
        };
        Ok(Self {
            id,
            secret,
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
                "Authorization received. Return to Jmail to finish setting up your account.",
            )
        } else {
            (
                "400 Bad Request",
                "Authorization could not be completed. Return to Jmail.",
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
}
