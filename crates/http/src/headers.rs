use crate::Result;
use axum::http::{HeaderMap, HeaderName, HeaderValue};
use serde_json::Value;

pub fn parse_headers(value: Option<Value>) -> Result<HeaderMap> {
    let mut headers = HeaderMap::new();
    let mut append = |key: &str, value: &Value, unique: bool| -> Result<()> {
        let name = HeaderName::from_bytes(key.as_bytes()).map_err(crate::Error::HeaderName)?;
        if matches!(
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
        ) {
            return Err(crate::Error::ManagedHeader(name.to_string()));
        };
        if !(!unique || !headers.contains_key(&name)) {
            return Err(crate::Error::DuplicateHeader(name.to_string()));
        }
        let value = value.as_str().ok_or(crate::Error::HeaderString)?;
        let value = HeaderValue::from_str(value).map_err(crate::Error::HeaderValue)?;
        headers
            .try_append(name, value)
            .map_err(crate::Error::HeaderCount)?;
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
                    return Err(crate::Error::HeaderPair);
                };
                append(key.as_str().ok_or(crate::Error::HeaderKey)?, value, false)?;
            }
        }
        _ => return Err(crate::Error::HeaderTable),
    }
    Ok(headers)
}
