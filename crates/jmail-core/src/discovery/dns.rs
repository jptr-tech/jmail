use std::time::Duration;

use reqwest::Client;
use serde::Deserialize;

pub(super) const MX: u16 = 15;
pub(super) const SRV: u16 = 33;

pub(super) struct Record {
    pub host: String,
    pub priority: u16,
    pub port: u16,
}

pub(super) async fn mail_exchanges(client: &Client, domain: &str) -> Vec<Record> {
    let mut records = lookup(domain, MX).await;
    if records.is_empty() {
        // Some local resolvers fail on MX queries while HTTPS still works.
        // Send only the domain to the fallback resolver.
        records = public_mx(client, domain).await.unwrap_or_default();
    }
    records
}

pub(super) async fn lookup(name: &str, kind: u16) -> Vec<Record> {
    let mut records = tokio::time::timeout(Duration::from_secs(3), system_lookup(name, kind))
        .await
        .unwrap_or_default();
    records.sort_by_key(|record| record.priority);
    records.truncate(4);
    records
}

async fn public_mx(client: &Client, domain: &str) -> Option<Vec<Record>> {
    #[derive(Deserialize)]
    struct Response {
        #[serde(rename = "Status")]
        status: u16,
        #[serde(default, rename = "Answer")]
        answers: Vec<Answer>,
    }
    #[derive(Deserialize)]
    struct Answer {
        #[serde(rename = "type")]
        kind: u16,
        data: String,
    }
    let result: Response = client
        .get("https://dns.google/resolve")
        .query(&[("name", domain), ("type", "MX")])
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?
        .json()
        .await
        .ok()?;
    if result.status != 0 {
        return None;
    }
    let mut records: Vec<_> = result
        .answers
        .into_iter()
        .filter(|answer| answer.kind == MX)
        .filter_map(|answer| {
            let (priority, host) = answer.data.split_once(' ')?;
            Record::new(host.trim(), priority.parse().ok()?, 0)
        })
        .collect();
    records.sort_by_key(|record| record.priority);
    records.truncate(4);
    Some(records)
}

impl Record {
    fn new(host: &str, priority: u16, port: u16) -> Option<Self> {
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        super::valid_hostname(&host).then_some(Self {
            host,
            priority,
            port,
        })
    }
}

#[cfg(not(windows))]
async fn system_lookup(name: &str, kind: u16) -> Vec<Record> {
    use hickory_resolver::TokioResolver;
    let Ok(builder) = TokioResolver::builder_tokio() else {
        return Vec::new();
    };
    let resolver = builder.build();
    let name = format!("{name}.");
    match kind {
        MX => resolver.mx_lookup(name).await.ok().map(|records| {
            records
                .iter()
                .filter_map(|record| {
                    Record::new(&record.exchange().to_utf8(), record.preference(), 0)
                })
                .collect()
        }),
        SRV => resolver.srv_lookup(name).await.ok().map(|records| {
            records
                .iter()
                .filter_map(|record| {
                    Record::new(&record.target().to_utf8(), record.priority(), record.port())
                })
                .collect()
        }),
        _ => None,
    }
    .unwrap_or_default()
}

#[cfg(windows)]
async fn system_lookup(name: &str, kind: u16) -> Vec<Record> {
    let name: Vec<_> = format!("{name}.").encode_utf16().chain([0]).collect();
    tokio::task::spawn_blocking(move || windows_lookup(&name, kind))
        .await
        .unwrap_or_default()
}

#[cfg(windows)]
fn windows_lookup(name: &[u16], kind: u16) -> Vec<Record> {
    use std::ptr::null_mut;
    use windows_sys::Win32::NetworkManagement::Dns::{
        DnsFree, DnsFreeRecordList, DnsQuery_W, DNS_QUERY_STANDARD, DNS_RECORDW,
    };

    let mut records = null_mut();
    let mut result = Vec::new();
    // DnsQuery_W owns the wide record list and its NUL-terminated strings
    // until DnsFree is called. Read union members only for their record type.
    unsafe {
        let status = DnsQuery_W(
            name.as_ptr(),
            kind,
            DNS_QUERY_STANDARD,
            null_mut(),
            &mut records,
            null_mut(),
        );
        if status == 0 {
            let mut current = records.cast::<DNS_RECORDW>();
            while let Some(record) = current.as_ref() {
                let (name, priority, port) = match record.wType {
                    MX if kind == MX => {
                        let mx = record.Data.MX;
                        (mx.pNameExchange, mx.wPreference, 0)
                    }
                    SRV if kind == SRV => {
                        let srv = record.Data.SRV;
                        (srv.pNameTarget, srv.wPriority, srv.wPort)
                    }
                    _ => (null_mut(), 0, 0),
                };
                if !name.is_null() {
                    let name: Vec<_> = (0..256)
                        .map(|index| *name.add(index))
                        .take_while(|character| *character != 0)
                        .collect();
                    if let Some(record) =
                        Record::new(&String::from_utf16_lossy(&name), priority, port)
                    {
                        result.push(record);
                    }
                }
                current = record.pNext;
            }
        }
        if !records.is_null() {
            DnsFree(records.cast(), DnsFreeRecordList);
        }
    }
    result
}
