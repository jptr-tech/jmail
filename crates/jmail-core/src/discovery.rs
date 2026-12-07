//! Thunderbird-compatible discovery for IMAP and SMTP settings.

use std::time::Duration;

use reqwest::{Client, Url};
use roxmltree::Node;

use crate::{Account, AuthKind, Error, Provider, Result, Security};

mod dns;

/// Discover published mail settings and check common encrypted endpoints as a fallback.
pub async fn discover(email: &str) -> Result<Option<Account>> {
    let email = email.trim();
    let (_, domain) = email.rsplit_once('@').ok_or_else(invalid_email)?;
    let domain = Url::parse(&format!("https://{domain}")).map_err(|_| invalid_email())?;
    let host = domain.domain().ok_or_else(invalid_email)?;
    if !valid_hostname(host)
        || domain.as_str() != format!("https://{host}/")
        || email.matches('@').count() != 1
        || email.starts_with('@')
        || email.chars().any(char::is_whitespace)
    {
        return Err(invalid_email());
    }
    if let Some(account) = known_provider(host, email) {
        return Ok(Some(account));
    }

    let client = Client::builder()
        .https_only(true)
        .timeout(Duration::from_secs(4))
        .redirect(reqwest::redirect::Policy::limited(4))
        .build()
        .map_err(|error| Error::Network(format!("Autoconfig: {error}")))?;
    let subdomain_url = format!("https://autoconfig.{host}/mail/config-v1.1.xml");
    let well_known_url = format!("https://{host}/.well-known/autoconfig/mail/config-v1.1.xml");
    let subdomain = document(&client, &subdomain_url, email);
    let well_known = document(&client, &well_known_url, email);
    let ispdb = ispdb(&client, host, email);
    let domain_configuration = async { tokio::join!(subdomain, well_known, ispdb) };
    let (configuration, mx, advertised) = tokio::join!(
        domain_configuration,
        dns::mail_exchanges(&client, host),
        advertised_servers(host),
    );

    if let Some(account) = configuration.0.or(configuration.1).or(configuration.2) {
        return Ok(Some(account));
    }

    if let Some(account) = mx
        .iter()
        .find_map(|record| known_provider(&record.host, email))
    {
        return Ok(Some(account));
    }
    if advertised.0.is_some() && advertised.1.is_some() {
        return Ok(account_from_endpoints(email, advertised.0, advertised.1));
    }
    let domains = mx_provider_domains(host, &mx);
    let mut probe_domains = vec![host];
    probe_domains.extend(domains.iter().copied().take(4));
    let mut ispdb_domains = Vec::new();
    for domain in mx.iter().map(|record| record.host.as_str()).chain(domains) {
        if domain != host && !ispdb_domains.contains(&domain) {
            ispdb_domains.push(domain);
        }
    }
    let (provider_configs, incoming, outgoing) = tokio::join!(
        futures_util::future::join_all(
            ispdb_domains
                .into_iter()
                .take(8)
                .map(|domain| self::ispdb(&client, domain, email))
        ),
        async {
            match advertised.0 {
                Some(server) => Some(server),
                None => probe_common_hosts(&probe_domains, true).await,
            }
        },
        async {
            match advertised.1 {
                Some(server) => Some(server),
                None => probe_common_hosts(&probe_domains, false).await,
            }
        },
    );
    Ok(provider_configs
        .into_iter()
        .flatten()
        .next()
        .or_else(|| account_from_endpoints(email, incoming, outgoing)))
}

fn invalid_email() -> Error {
    Error::Config("Enter a complete email address.".into())
}

fn mx_provider_domains<'a>(email_domain: &str, records: &'a [dns::Record]) -> Vec<&'a str> {
    let mut domains = Vec::new();
    for record in records {
        let Some(base) = psl::domain_str(&record.host) else {
            continue;
        };
        // Try provider names through the registrable domain. A public suffix
        // such as co.uk has no relationship to the individual provider.
        let mut candidate = record.host.as_str();
        while candidate != base {
            let Some((_, parent)) = candidate.split_once('.') else {
                break;
            };
            candidate = parent;
            if candidate != email_domain && !domains.contains(&candidate) {
                domains.push(candidate);
            }
        }
        if base != email_domain && !domains.contains(&base) {
            domains.push(base);
        }
    }
    domains
}

#[derive(Clone)]
struct Endpoint {
    host: String,
    port: u16,
    security: Security,
}

async fn advertised_servers(domain: &str) -> (Option<Endpoint>, Option<Endpoint>) {
    async fn service(domain: &str, label: &str, security: Security) -> Option<Endpoint> {
        dns::lookup(&format!("{label}._tcp.{domain}"), dns::SRV)
            .await
            .into_iter()
            .find(|record| record.port != 0)
            .map(|record| Endpoint {
                host: record.host,
                port: record.port,
                security,
            })
    }
    let (imaps, imap, submissions, submission) = tokio::join!(
        service(domain, "_imaps", Security::Tls),
        service(domain, "_imap", Security::StartTls),
        service(domain, "_submissions", Security::Tls),
        service(domain, "_submission", Security::StartTls),
    );
    (imaps.or(imap), submissions.or(submission))
}

async fn probe_common_hosts(domains: &[&str], incoming: bool) -> Option<Endpoint> {
    use crate::imap::{self, ImapSettings, TlsTrust};
    use crate::smtp::{self, SmtpSettings};

    let prefix = if incoming { "imap" } else { "smtp" };
    let hosts = domains.iter().flat_map(|domain| {
        [
            format!("{prefix}.{domain}"),
            format!("mail.{domain}"),
            (*domain).to_owned(),
        ]
    });
    let (tls_port, starttls_port) = if incoming { (993, 143) } else { (465, 587) };
    let tests = hosts
        .flat_map(|host| {
            [
                Endpoint {
                    host: host.clone(),
                    port: tls_port,
                    security: Security::Tls,
                },
                Endpoint {
                    host,
                    port: starttls_port,
                    security: Security::StartTls,
                },
            ]
        })
        .map(|endpoint| async move {
            let check = async {
                let Endpoint {
                    host,
                    port,
                    security,
                } = &endpoint;
                if incoming {
                    imap::probe(
                        &ImapSettings {
                            host: host.clone(),
                            port: *port,
                            security: *security,
                            username: String::new(),
                        },
                        &TlsTrust::system()?,
                    )
                    .await
                } else {
                    smtp::probe(&SmtpSettings {
                        host: host.clone(),
                        port: *port,
                        security: *security,
                        username: String::new(),
                        accept_invalid_certs: false,
                    })
                    .await
                }
            };
            matches!(
                tokio::time::timeout(Duration::from_secs(3), check).await,
                Ok(Ok(()))
            )
            .then_some(endpoint)
        });
    futures_util::future::join_all(tests)
        .await
        .into_iter()
        .flatten()
        .next()
}

fn account_from_endpoints(
    email: &str,
    incoming: Option<Endpoint>,
    outgoing: Option<Endpoint>,
) -> Option<Account> {
    if incoming.is_none() && outgoing.is_none() {
        return None;
    }

    let mut account = Account::generic(email);
    if let Some(incoming) = incoming {
        account.imap_host = incoming.host;
        account.imap_port = incoming.port;
        account.imap_security = incoming.security;
    }
    if let Some(outgoing) = outgoing {
        account.smtp_host = outgoing.host;
        account.smtp_port = outgoing.port;
        account.smtp_security = outgoing.security;
    }
    Some(account)
}

fn valid_hostname(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 253
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
}

fn known_provider(domain: &str, email: &str) -> Option<Account> {
    let matches = |name: &str| {
        domain == name
            || domain
                .strip_suffix(name)
                .is_some_and(|prefix| prefix.ends_with('.'))
    };
    if ["gmail.com", "googlemail.com", "google.com"]
        .into_iter()
        .any(matches)
    {
        return Some(Account::google(email));
    }
    if ["outlook.com", "hotmail.com", "live.com", "msn.com"]
        .into_iter()
        .any(matches)
    {
        let personal = matches!(
            domain,
            "outlook.com" | "hotmail.com" | "live.com" | "msn.com"
        );
        return Some(microsoft_account(email, personal));
    }
    None
}

pub fn microsoft_account(email: &str, personal: bool) -> Account {
    let mut account = Account::generic(email);
    account.name = "Microsoft".into();
    account.provider = Provider::Microsoft;
    account.auth = AuthKind::OAuth2;
    account.imap_host = "outlook.office365.com".into();
    account.smtp_host = if personal {
        "smtp-mail.outlook.com"
    } else {
        "smtp.office365.com"
    }
    .into();
    account.smtp_port = 587;
    account.smtp_security = Security::StartTls;
    account
}

async fn ispdb(client: &Client, domain: &str, email: &str) -> Option<Account> {
    document(
        client,
        &format!("https://autoconfig.thunderbird.net/v1.1/{domain}"),
        email,
    )
    .await
}

async fn document(client: &Client, url: &str, email: &str) -> Option<Account> {
    let mut url = Url::parse(url).ok()?;
    if url.path().ends_with(".xml") {
        url.query_pairs_mut().append_pair("emailaddress", email);
    }
    let mut response = client.get(url).send().await.ok()?.error_for_status().ok()?;
    let mut data = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if data.len() + chunk.len() > 256 * 1024 {
            return None;
        }
        data.extend(chunk);
    }
    parse(std::str::from_utf8(&data).ok()?, email)
}

fn parse(xml: &str, email: &str) -> Option<Account> {
    let doc = roxmltree::Document::parse(xml).ok()?;
    let provider_node = doc
        .root_element()
        .children()
        .find(|node| node.has_tag_name("emailProvider"))?;
    for incoming in provider_node
        .children()
        .filter(|node| {
            node.has_tag_name("incomingServer") && node.attribute("type") == Some("imap")
        })
        .filter_map(|node| server(node, email))
    {
        for outgoing in provider_node
            .children()
            .filter(|node| {
                node.has_tag_name("outgoingServer") && node.attribute("type") == Some("smtp")
            })
            .filter_map(|node| server(node, email))
        {
            if incoming.username != outgoing.username {
                continue;
            }
            let provider = match (incoming.host.as_str(), outgoing.host.as_str()) {
                ("imap.gmail.com", "smtp.gmail.com") => Provider::Google,
                ("outlook.office365.com", "smtp.office365.com" | "smtp-mail.outlook.com") => {
                    Provider::Microsoft
                }
                _ => Provider::Generic,
            };
            let accepts = |auth| incoming.auth.contains(&auth) && outgoing.auth.contains(&auth);
            let auth = if provider != Provider::Generic && accepts(AuthKind::OAuth2) {
                AuthKind::OAuth2
            } else if accepts(AuthKind::Password) {
                AuthKind::Password
            } else {
                continue;
            };
            let mut account = Account::generic(email);
            account.name = child(provider_node, "displayName")
                .unwrap_or(email)
                .to_owned();
            account.username = incoming.username;
            account.auth = auth;
            account.provider = provider;
            account.imap_host = incoming.host;
            account.imap_port = incoming.port;
            account.imap_security = incoming.security;
            account.smtp_host = outgoing.host;
            account.smtp_port = outgoing.port;
            account.smtp_security = outgoing.security;
            return Some(account);
        }
    }
    None
}

struct Server {
    host: String,
    port: u16,
    username: String,
    security: Security,
    auth: Vec<AuthKind>,
}

fn child<'a, 'input>(node: Node<'a, 'input>, tag: &str) -> Option<&'a str> {
    node.children()
        .find(|child| child.has_tag_name(tag))?
        .text()
        .map(str::trim)
}

fn server(node: Node<'_, '_>, email: &str) -> Option<Server> {
    let (local, domain) = email.rsplit_once('@')?;
    let expand = |value: &str| {
        value
            .replace("%EMAILADDRESS%", email)
            .replace("%EMAILLOCALPART%", local)
            .replace("%EMAILDOMAIN%", domain)
    };
    let host = expand(child(node, "hostname")?).to_ascii_lowercase();
    if !valid_hostname(&host) {
        return None;
    }
    let port = child(node, "port")?
        .parse()
        .ok()
        .filter(|port| *port != 0)?;
    let security = match child(node, "socketType")? {
        "SSL" | "SSL/TLS" => Security::Tls,
        "STARTTLS" => Security::StartTls,
        _ => return None,
    };
    let auth: Vec<_> = node
        .children()
        .filter(|node| node.has_tag_name("authentication"))
        .filter_map(|node| match node.text()?.trim() {
            "OAuth2" | "oauth2" => Some(AuthKind::OAuth2),
            "password-cleartext" | "plain" => Some(AuthKind::Password),
            _ => None,
        })
        .collect();
    if auth.is_empty() {
        return None;
    }
    Some(Server {
        host,
        port,
        username: expand(child(node, "username")?),
        security,
        auth,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mx_probes_stop_at_the_registrable_domain_and_skip_duplicates() {
        let mx = [
            dns::Record {
                host: "mx1.inbound.provider.co.uk".into(),
                priority: 10,
                port: 0,
            },
            dns::Record {
                host: "mx2.inbound.provider.co.uk".into(),
                priority: 20,
                port: 0,
            },
            dns::Record {
                host: "mx.example.net".into(),
                priority: 30,
                port: 0,
            },
            dns::Record {
                host: "provider.com".into(),
                priority: 40,
                port: 0,
            },
        ];
        assert_eq!(
            mx_provider_domains("example.net", &mx),
            ["inbound.provider.co.uk", "provider.co.uk", "provider.com"],
        );
        assert!(known_provider("mailserver.purelymail.com", "me@example.net").is_none());
    }

    #[test]
    fn reads_thunderbird_xml() {
        let xml = r#"<clientConfig><emailProvider>
          <incomingServer type="imap"><hostname>imap.%EMAILDOMAIN%</hostname><port>993</port>
            <socketType>SSL</socketType><authentication>password-cleartext</authentication>
            <username>%EMAILADDRESS%</username></incomingServer>
          <outgoingServer type="smtp"><hostname>smtp.%EMAILDOMAIN%</hostname><port>587</port>
            <socketType>STARTTLS</socketType><authentication>password-cleartext</authentication>
            <username>%EMAILADDRESS%</username></outgoingServer>
        </emailProvider></clientConfig>"#;
        let account = parse(xml, "me@example.net").unwrap();
        assert_eq!(account.imap_host, "imap.example.net");
        assert_eq!(account.smtp_security, Security::StartTls);
        assert!(parse(&xml.replace("STARTTLS", "plain"), "me@example.net").is_none());
        let with_oauth_first = xml.replace(
            "<authentication>password-cleartext",
            "<authentication>OAuth2</authentication><authentication>password-cleartext",
        );
        assert_eq!(
            parse(&with_oauth_first, "me@example.net").unwrap().auth,
            AuthKind::Password
        );
    }

    #[tokio::test]
    #[ignore = "requires network access and JMAIL_TEST_PURELYMAIL_ADDRESS"]
    async fn discovers_a_live_purelymail_domain() {
        let email = std::env::var("JMAIL_TEST_PURELYMAIL_ADDRESS").unwrap();
        let account = discover(&email).await.unwrap().unwrap();
        assert_eq!(account.username, email);
        assert_eq!(
            (
                account.imap_host.as_str(),
                account.imap_port,
                account.imap_security
            ),
            ("imap.purelymail.com", 993, Security::Tls)
        );
        assert_eq!(
            (
                account.smtp_host.as_str(),
                account.smtp_port,
                account.smtp_security
            ),
            ("smtp.purelymail.com", 465, Security::Tls)
        );
    }

    #[tokio::test]
    #[ignore = "requires live public DNS"]
    async fn discovers_published_services_for_a_provider_outside_the_presets() {
        let (incoming, outgoing) = advertised_servers("fastmail.com").await;
        let account = account_from_endpoints("example@fastmail.com", incoming, outgoing).unwrap();
        assert_eq!(
            (account.imap_host.as_str(), account.imap_port),
            ("imap.fastmail.com", 993)
        );
        assert_eq!(account.smtp_host, "smtp.fastmail.com");
        assert_eq!(account.username, "example@fastmail.com");
    }
}
