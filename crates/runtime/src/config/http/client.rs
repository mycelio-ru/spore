use super::{decode, timeout};
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::Value;
use spore_http::{
    Limits,
    http::{HeaderMap, HeaderName, HeaderValue},
};
use std::collections::BTreeMap;
use toml::Table;

pub use spore_http::ClientOptions as HttpClient;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClientDeclaration {
    id: String,
    base_url: Option<String>,
    timeout_ms: Option<u64>,
    max_response_bytes: Option<usize>,
    headers: Option<Value>,
}

pub(crate) fn headers(value: Option<Value>) -> Result<HeaderMap> {
    let mut headers = HeaderMap::new();
    let mut append = |key: &str, value: &Value, unique: bool| -> Result<()> {
        let name = HeaderName::from_bytes(key.as_bytes()).context("invalid header name")?;
        ensure!(
            !matches!(
                name.as_str(),
                "connection"
                    | "keep-alive"
                    | "proxy-connection"
                    | "transfer-encoding"
                    | "upgrade"
                    | "te"
                    | "trailer"
                    | "host"
                    | "content-length"
            ),
            "transport controls header '{name}'"
        );
        ensure!(
            !unique || !headers.contains_key(&name),
            "duplicate header '{name}'"
        );
        let value = value.as_str().context("header value must be a string")?;
        let value = HeaderValue::from_str(value).context("invalid header value")?;
        headers
            .try_append(name, value)
            .context("too many headers")?;
        Ok(())
    };
    match value {
        None => (),
        Some(Value::Object(table)) => {
            for (key, value) in table {
                append(&key, &value, true)?;
            }
        }
        Some(Value::Array(entries)) => {
            for pair in entries {
                let [key, value] = pair.as_array().map(Vec::as_slice).unwrap_or_default() else {
                    bail!("expected a header pair");
                };
                append(
                    key.as_str().context("header name must be a string")?,
                    value,
                    false,
                )?;
            }
        }
        _ => bail!("expected a header table or array of pairs"),
    }
    Ok(headers)
}

pub(in crate::config) fn clients(entries: Vec<Table>) -> Result<BTreeMap<String, HttpClient>> {
    let mut clients = BTreeMap::new();
    for table in entries {
        let d: ClientDeclaration = decode(table, "http-client")?;
        ensure!(!d.id.trim().is_empty(), "empty http-client id");
        ensure!(
            !clients.contains_key(&d.id),
            "duplicate http-client '{}'",
            d.id
        );
        let base_url = d
            .base_url
            .map(|raw| spore_http::absolute_http_url(&raw))
            .transpose()
            .with_context(|| format!("http-client '{}'.base_url", d.id))?;
        let defaults = Limits::default();
        let max_response_bytes = d.max_response_bytes.unwrap_or(defaults.max_request_bytes);
        ensure!(
            max_response_bytes > 0,
            "http-client '{}'.max_response_bytes must be positive",
            d.id
        );
        clients.insert(
            d.id.clone(),
            HttpClient {
                base_url,
                max_response_bytes,
                timeout: timeout(d.timeout_ms, defaults.timeout)
                    .with_context(|| format!("http-client '{}'", d.id))?,
                headers: headers(d.headers)
                    .with_context(|| format!("http-client '{}'.headers", d.id))?,
            },
        );
    }
    Ok(clients)
}
