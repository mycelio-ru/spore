use anyhow::{Result, ensure};
use reqwest::{
    Body, Client, Method, Url,
    header::{CONTENT_TYPE, HeaderMap, HeaderValue},
};
use std::time::Duration;

#[derive(Clone)]
pub struct ClientOptions {
    pub base_url: Option<Url>,
    pub timeout: Duration,
    pub max_response_bytes: usize,
    pub headers: HeaderMap,
}

pub struct NamedClient {
    transport: Client,
    options: ClientOptions,
}

impl ClientOptions {
    pub fn build(&self) -> Result<NamedClient> {
        ensure!(
            self.max_response_bytes > 0,
            "response limit must be positive"
        );
        Ok(NamedClient {
            transport: super::client(self.timeout)?,
            options: self.clone(),
        })
    }
}

impl NamedClient {
    fn resolve(&self, target: &str) -> Result<Url> {
        let url = if let Some(base) = &self.options.base_url {
            let url = base.join(target)?;
            ensure!(
                url.origin() == base.origin(),
                "URL is outside the configured origin"
            );
            url
        } else {
            absolute_http_url(target)?
        };
        ensure!(
            matches!(url.scheme(), "http" | "https") && url.has_host(),
            "expected HTTP(S) URL"
        );
        Ok(url)
    }

    pub async fn connect_websocket(
        &self,
        target: &str,
        owner: tokio::sync::watch::Receiver<()>,
    ) -> Result<std::sync::Arc<crate::websocket::Session>> {
        use reqwest::header::*;
        use tokio_tungstenite::tungstenite::{
            handshake::{client::generate_key, derive_accept_key},
            protocol::Role,
        };
        let mapped = target.split_once("://").and_then(|(scheme, rest)| {
            if scheme.eq_ignore_ascii_case("ws") {
                Some(format!("http://{rest}"))
            } else if scheme.eq_ignore_ascii_case("wss") {
                Some(format!("https://{rest}"))
            } else {
                None
            }
        });
        let url = self.resolve(mapped.as_deref().unwrap_or(target))?;
        ensure!(
            url.fragment().is_none(),
            "WebSocket URL contains a fragment"
        );
        let key = generate_key();
        let accept = derive_accept_key(key.as_bytes());
        let mut headers = self.options.headers.clone();
        ensure!(
            !headers
                .keys()
                .any(|k| k.as_str().starts_with("sec-websocket-")),
            "transport controls Sec-WebSocket headers"
        );
        headers.insert(CONNECTION, HeaderValue::from_static("Upgrade"));
        headers.insert(UPGRADE, HeaderValue::from_static("websocket"));
        headers.insert(SEC_WEBSOCKET_VERSION, HeaderValue::from_static("13"));
        headers.insert(SEC_WEBSOCKET_KEY, key.parse()?);
        let io = tokio::time::timeout(self.options.timeout, async {
            let response = self
                .transport
                .get(url)
                .version(reqwest::Version::HTTP_11)
                .headers(headers)
                .send()
                .await
                .map_err(reqwest::Error::without_url)?;
            ensure!(
                response.status() == reqwest::StatusCode::SWITCHING_PROTOCOLS,
                "WebSocket handshake returned {}",
                response.status()
            );
            let h = response.headers();
            ensure!(
                crate::websocket::token(h, CONNECTION, "upgrade")
                    && crate::websocket::token(h, UPGRADE, "websocket")
                    && h.get_all(SEC_WEBSOCKET_ACCEPT).iter().count() == 1
                    && h.get(SEC_WEBSOCKET_ACCEPT)
                        .is_some_and(|v| v.as_bytes() == accept.as_bytes())
                    && !h.contains_key(SEC_WEBSOCKET_PROTOCOL)
                    && !h.contains_key(SEC_WEBSOCKET_EXTENSIONS),
                "invalid WebSocket handshake response"
            );
            Ok::<_, anyhow::Error>(
                response
                    .upgrade()
                    .await
                    .map_err(reqwest::Error::without_url)?,
            )
        })
        .await??;
        Ok(crate::websocket::Session::start(
            io,
            Role::Client,
            self.options.max_response_bytes,
            owner,
            None,
        )
        .await)
    }

    pub async fn request(
        &self,
        method: Method,
        target: &str,
        query: &[(String, String)],
        overrides: HeaderMap,
        body: Option<(Body, &'static str)>,
    ) -> Result<super::http::Response<Vec<u8>>> {
        let mut url = self.resolve(target)?;
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        let mut headers = self.options.headers.clone();
        headers.extend(overrides);
        let mut request = self.transport.request(method, url);
        if let Some((body, content_type)) = body {
            headers
                .entry(CONTENT_TYPE)
                .or_insert(HeaderValue::from_static(content_type));
            request = request.body(body);
        }
        let mut response = request
            .headers(headers)
            .send()
            .await
            .map_err(reqwest::Error::without_url)?;
        let limit = self.options.max_response_bytes;
        ensure!(
            response.content_length().is_none_or(|n| n <= limit as u64),
            "HTTP response exceeds {limit} bytes"
        );
        let mut payload = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(reqwest::Error::without_url)?
        {
            ensure!(
                chunk.len() <= limit - payload.len(),
                "HTTP response exceeds {limit} bytes"
            );
            payload.extend_from_slice(&chunk);
        }
        let mut result = super::http::Response::new(payload);
        *result.status_mut() = response.status();
        *result.version_mut() = response.version();
        *result.headers_mut() = std::mem::take(response.headers_mut());
        Ok(result)
    }
}

pub fn absolute_http_url(raw: &str) -> Result<Url> {
    let (scheme, address) = raw
        .split_once("://")
        .ok_or_else(|| anyhow::anyhow!("expected absolute HTTP(S) URL"))?;
    ensure!(
        (scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http"))
            && !address.is_empty()
            && !address.starts_with('/')
            && !raw.contains('\\')
            && raw.trim() == raw
            && !raw.chars().any(char::is_control),
        "expected absolute HTTP(S) URL"
    );
    let url = Url::parse(raw)?;
    ensure!(url.has_host(), "expected URL with a host");
    Ok(url)
}
