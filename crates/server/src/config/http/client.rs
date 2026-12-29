use super::{decode, timeout};
use crate::errors::{Error, Result};
use http::parse_headers;
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;
use toml::Table;

pub use http::ClientOptions as HttpClient;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClientDeclaration {
    id: String,
    base_url: Option<String>,
    timeout_ms: Option<u64>,
    max_response_bytes: Option<usize>,
    headers: Option<Value>,
}

pub(in crate::config) fn clients(entries: Vec<Table>) -> Result<BTreeMap<String, HttpClient>> {
    let mut clients = BTreeMap::new();
    for table in entries {
        let d: ClientDeclaration = decode(table, "http-client")?;
        if d.id.trim().is_empty() {
            return Err(Error::ClientId);
        }
        if clients.contains_key(&d.id) {
            return Err(Error::ClientDuplicate(format!(
                "duplicate http-client '{}'",
                d.id
            )));
        }
        let base_url = d
            .base_url
            .map(|raw| http::absolute_http_url(&raw))
            .transpose()
            .map_err(|source| {
                Error::ClientUrl(format!("http-client '{}'.base_url", d.id), Box::new(source))
            })?;
        let defaults = HttpClient::default();
        let max_response_bytes = d.max_response_bytes.unwrap_or(defaults.max_response_bytes);
        if max_response_bytes == 0 {
            return Err(Error::ResponseLimit(format!(
                "http-client '{}'.max_response_size must be positive",
                d.id
            )));
        }
        clients.insert(
            d.id.clone(),
            HttpClient {
                base_url,
                max_response_bytes,
                timeout: timeout(d.timeout_ms, defaults.timeout).map_err(|source| {
                    Error::Client(format!("http-client '{}'", d.id), Box::new(source))
                })?,
                headers: parse_headers(d.headers).map_err(|source| {
                    Error::Headers(format!("http-client '{}'.headers", d.id), Box::new(source))
                })?,
            },
        );
    }
    Ok(clients)
}
