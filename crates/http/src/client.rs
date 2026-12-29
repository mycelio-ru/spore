use crate::Result;
use reqwest::{
    Body, Client, Method, Url,
    header::{CONTENT_TYPE, HeaderMap, HeaderValue},
};
use std::time::Duration;

/// A pooled HTTP(S) client. Status codes and redirects are returned to the caller.
/// `Response::chunk` reads the body incrementally under the same deadline as the headers.
pub fn client(timeout: Duration) -> Result<Client> {
    if timeout.is_zero() {
        return Err(crate::Error::ClientTimeout);
    }
    Ok(Client::builder()
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .build()?)
}

#[derive(Clone)]
pub struct ClientOptions {
    pub base_url: Option<Url>,
    pub timeout: Duration,
    pub max_response_bytes: usize,
    pub headers: HeaderMap,
}

impl Default for ClientOptions {
    fn default() -> Self {
        let limits = super::Limits::default();
        Self {
            base_url: None,
            timeout: limits.timeout,
            max_response_bytes: limits.max_request_bytes,
            headers: HeaderMap::new(),
        }
    }
}

pub struct NamedClient {
    transport: Client,
    options: ClientOptions,
}

impl ClientOptions {
    pub fn build(&self) -> Result<NamedClient> {
        if self.max_response_bytes == 0 {
            return Err(crate::Error::ResponseLimit);
        }
        Ok(NamedClient {
            transport: client(self.timeout)?,
            options: self.clone(),
        })
    }
}

impl NamedClient {
    fn resolve(&self, target: &str) -> Result<Url> {
        let url = if let Some(base) = &self.options.base_url {
            let url = base.join(target)?;
            if url.origin() != base.origin() {
                return Err(crate::Error::Origin);
            }
            url
        } else {
            absolute_http_url(target)?
        };
        if !(matches!(url.scheme(), "http" | "https") && url.has_host()) {
            return Err(crate::Error::Scheme);
        }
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
        if url.fragment().is_some() {
            return Err(crate::Error::Fragment);
        }
        let key = generate_key();
        let accept = derive_accept_key(key.as_bytes());
        let mut headers = self.options.headers.clone();
        if headers
            .keys()
            .any(|k| k.as_str().starts_with("sec-websocket-"))
        {
            return Err(crate::Error::ManagedHandshake);
        };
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
            if response.status() != reqwest::StatusCode::SWITCHING_PROTOCOLS {
                return Err(crate::Error::Handshake(response.status()));
            }
            let h = response.headers();
            if !(crate::websocket::token(h, CONNECTION, "upgrade")
                && crate::websocket::token(h, UPGRADE, "websocket")
                && h.get_all(SEC_WEBSOCKET_ACCEPT).iter().count() == 1
                && h.get(SEC_WEBSOCKET_ACCEPT)
                    .is_some_and(|v| v.as_bytes() == accept.as_bytes())
                && !h.contains_key(SEC_WEBSOCKET_PROTOCOL)
                && !h.contains_key(SEC_WEBSOCKET_EXTENSIONS))
            {
                return Err(crate::Error::InvalidHandshake);
            };
            Ok::<_, crate::Error>(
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
        let (parts, stream) = self
            .request_stream(method, target, query, overrides, body)
            .await?
            .into_parts();
        Ok(super::http::Response::from_parts(
            parts,
            stream.collect().await?,
        ))
    }

    pub async fn request_stream(
        &self,
        method: Method,
        target: &str,
        query: &[(String, String)],
        overrides: HeaderMap,
        body: Option<(Body, &'static str)>,
    ) -> Result<super::http::Response<ResponseStream>> {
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
        if !(response.content_length().is_none_or(|n| n <= limit as u64)) {
            return Err(crate::Error::ResponseTooLarge(limit));
        }
        let mut result = super::http::Response::new(());
        *result.status_mut() = response.status();
        *result.version_mut() = response.version();
        *result.headers_mut() = std::mem::take(response.headers_mut());
        Ok(result.map(|_| ResponseStream {
            response,
            remaining: limit,
            limit,
        }))
    }
}

pub struct ResponseStream {
    response: reqwest::Response,
    remaining: usize,
    limit: usize,
}

impl ResponseStream {
    pub async fn collect(mut self) -> Result<Vec<u8>> {
        let mut payload = Vec::new();
        while let Some(chunk) = self.chunk().await? {
            payload.extend_from_slice(&chunk);
        }
        Ok(payload)
    }

    pub async fn chunk(&mut self) -> Result<Option<super::body::Bytes>> {
        let chunk = self
            .response
            .chunk()
            .await
            .map_err(reqwest::Error::without_url)?;
        if let Some(bytes) = &chunk {
            if bytes.len() > self.remaining {
                return Err(crate::Error::ResponseTooLarge(self.limit));
            }
            self.remaining -= bytes.len();
        }
        Ok(chunk)
    }
}

pub fn service_url(raw: &str) -> Option<Url> {
    let url = absolute_http_url(raw).ok()?;
    if !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() {
        return None;
    }
    let local = match url.host()? {
        url::Host::Ipv4(ip) => ip.is_loopback(),
        url::Host::Ipv6(ip) => ip.is_loopback(),
        url::Host::Domain(name) => name == "localhost",
    };
    (url.scheme() == "https" || local).then_some(url)
}

pub fn absolute_http_url(raw: &str) -> Result<Url> {
    let (scheme, address) = raw
        .split_once("://")
        .ok_or_else(|| crate::Error::AbsoluteUrl)?;
    if !((scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http"))
        && !address.is_empty()
        && !address.starts_with('/')
        && !raw.contains('\\')
        && raw.trim() == raw
        && !raw.chars().any(char::is_control))
    {
        return Err(crate::Error::AbsoluteUrl);
    };
    let url = Url::parse(raw)?;
    if !url.has_host() {
        return Err(crate::Error::MissingHost);
    }
    Ok(url)
}

pub fn is_connect(error: &crate::Error) -> bool {
    matches!(error, crate::Error::Request(e) if e.is_connect())
}

pub fn is_timeout(error: &crate::Error) -> bool {
    matches!(error, crate::Error::Request(e) if e.is_timeout())
}
