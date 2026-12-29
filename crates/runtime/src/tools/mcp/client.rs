use super::{VERSION, stdio};
use crate::errors::ToolError;
use crate::{bindings::Resources, tools::Contract};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use http::{
    ClientOptions, NamedClient, ResponseStream, SseDecoder,
    http::{HeaderMap, HeaderName, HeaderValue, Method, header},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

type Result<T> = std::result::Result<T, ToolError>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Connection {
    url: Option<String>,
    command: Option<String>,
    args: Option<Vec<String>>,
    pub tool: String,
}

enum Client {
    Named(String),
    System(Arc<NamedClient>),
}

pub struct Pool<'a> {
    dir: &'a std::path::Path,
    system: Option<Arc<NamedClient>>,
    processes: BTreeMap<(String, Vec<String>), Arc<stdio::Endpoint>>,
}

impl<'a> Pool<'a> {
    pub fn new(dir: &'a std::path::Path) -> Self {
        Self {
            dir,
            system: None,
            processes: BTreeMap::new(),
        }
    }
}

enum Transport {
    Http { client: Client, url: String },
    Stdio(Arc<stdio::Endpoint>),
}

pub(in crate::tools) enum Ready<'a> {
    Http {
        client: &'a NamedClient,
        url: &'a str,
    },
    Stdio(stdio::Ready),
}

pub struct Remote {
    transport: Transport,
    description: Option<String>,
}

impl Connection {
    pub fn resolve(
        self,
        name: Option<String>,
        description: Option<String>,
        clients: &BTreeMap<String, ClientOptions>,
        pool: &mut Pool<'_>,
    ) -> crate::Result<Remote> {
        if !(!self.tool.trim().is_empty() && self.tool.len() <= 512) {
            return Err(crate::Error::McpTool);
        }
        if let Some(command) = self.command {
            if !(self.url.is_none() && name.is_none()) {
                return Err(crate::Error::McpStdio);
            }
            let args = self.args.unwrap_or_default();
            if !(!command.trim().is_empty()
                && !command.contains('\0')
                && !args.iter().any(|a| a.contains('\0')))
            {
                return Err(crate::Error::McpCommand);
            };
            let endpoint =
                pool.processes
                    .entry((command, args))
                    .or_insert_with_key(|(command, args)| {
                        Arc::new(stdio::Endpoint::new(pool.dir, command, args))
                    });
            return Ok(Remote {
                transport: Transport::Stdio(endpoint.clone()),
                description,
            });
        }
        if self.args.is_some() {
            return Err(crate::Error::McpArgs);
        }
        let system = &mut pool.system;
        let mut url = self.url.ok_or(crate::Error::McpMissing)?;
        if !(!url.trim().is_empty()
            && url.trim() == url
            && !url.contains('\\')
            && !url.chars().any(char::is_control))
        {
            return Err(crate::Error::McpUrl);
        };
        let client = if let Some(name) = name {
            let options = clients
                .get(&name)
                .ok_or_else(|| crate::Error::McpClient(format!("unknown http-client '{name}'")))?;
            if options
                .headers
                .keys()
                .any(|key| key.as_str().starts_with("mcp-"))
            {
                return Err(crate::Error::McpHeaders);
            };
            if let Some(base) = &options.base_url {
                let target = base
                    .join(&url)
                    .map_err(|source| crate::Error::McpEndpoint(Box::new(source)))?;
                if target.origin() != base.origin() {
                    return Err(crate::Error::McpOrigin);
                }
                url = target.to_string();
            }
            Client::Named(name)
        } else {
            if system.is_none() {
                *system = Some(Arc::new(ClientOptions::default().build()?));
            }
            Client::System(system.as_ref().unwrap().clone())
        };
        let url = crate::http::service_url(&url).ok_or(crate::Error::McpScheme)?;
        Ok(Remote {
            transport: Transport::Http {
                client,
                url: url.into(),
            },
            description,
        })
    }
}

fn encode(value: &str) -> Result<HeaderValue> {
    if value.trim() != value
        || !value.bytes().all(|b| b.is_ascii_graphic() || b == b' ')
        || (value.starts_with("=?base64?") && value.ends_with("?="))
    {
        format!("=?base64?{}?=", STANDARD.encode(value))
            .parse()
            .map_err(|_| ToolError::Invalid)
    } else {
        value.parse().map_err(|_| ToolError::Invalid)
    }
}

#[derive(Default)]
pub(in crate::tools) struct Mirrors(Vec<(HeaderName, Vec<String>)>);

impl Mirrors {
    pub(in crate::tools) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub(in crate::tools) fn parse(schema: &Value) -> Result<Self> {
        fn collect(
            schema: &Value,
            path: &mut Vec<String>,
            mirrors: &mut Mirrors,
            names: &mut std::collections::BTreeSet<String>,
        ) -> Result<()> {
            let Some(properties) = schema["properties"].as_object() else {
                return Ok(());
            };
            for (key, field) in properties {
                path.push(key.clone());
                if let Some(suffix) = field.get("x-mcp-header") {
                    let suffix = suffix
                        .as_str()
                        .filter(|s| !s.is_empty() && s.len() <= 256)
                        .ok_or(ToolError::Invalid)?;
                    let header = HeaderName::from_bytes(format!("mcp-param-{suffix}").as_bytes())
                        .map_err(|_| ToolError::Invalid)?;
                    if !matches!(
                        field["type"].as_str(),
                        Some("string" | "boolean" | "integer")
                    ) || !names.insert(header.as_str().to_owned())
                    {
                        return Err(ToolError::Invalid);
                    }
                    mirrors.0.push((header, path.clone()));
                } else {
                    collect(field, path, mirrors, names)?;
                }
                path.pop();
            }
            Ok(())
        }
        let mut mirrors = Self::default();
        collect(
            schema,
            &mut Vec::new(),
            &mut mirrors,
            &mut Default::default(),
        )?;
        Ok(mirrors)
    }

    pub(in crate::tools) fn headers(&self, args: &Value) -> Result<HeaderMap> {
        let mut headers = HeaderMap::new();
        for (header, path) in &self.0 {
            let value = path.iter().fold(args, |v, key| &v[key]);
            let text = match value {
                Value::Null => continue,
                Value::Bool(_) => value.to_string(),
                Value::String(s) => s.clone(),
                Value::Number(n) if n.as_i64().is_some_and(|v| v.unsigned_abs() < (1 << 53)) => {
                    n.to_string()
                }
                _ => return Err(ToolError::Arguments),
            };
            headers
                .try_insert(header.clone(), encode(&text)?)
                .map_err(|_| ToolError::Invalid)?;
        }
        Ok(headers)
    }
}

async fn http(
    client: &NamedClient,
    url: &str,
    request: &Value,
    mut headers: HeaderMap,
    lost: ToolError,
) -> Result<Value> {
    headers.insert(
        header::ACCEPT,
        HeaderValue::from_static("application/json, text/event-stream"),
    );
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    headers.insert("mcp-protocol-version", HeaderValue::from_static(VERSION));
    headers.insert("mcp-method", encode(request["method"].as_str().unwrap())?);
    if let Some(name) = request["params"]["name"].as_str() {
        headers.insert("mcp-name", encode(name)?);
    }
    let body = http::body::Bytes::from(request.to_string());
    let mut delays = [50, 150].into_iter();
    let response = loop {
        match client
            .request_stream(
                Method::POST,
                url,
                &[],
                headers.clone(),
                Some((body.clone().into(), "application/json")),
            )
            .await
        {
            Ok(response) => break response,
            Err(e) if http::is_connect(&e) => {
                let delay = delays.next().ok_or(ToolError::Unavailable)?;
                tokio::time::sleep(Duration::from_millis(delay)).await;
            }
            Err(e) if http::is_timeout(&e) => return Err(ToolError::Timeout),
            Err(_) => return Err(lost),
        }
    };
    match response.status().as_u16() {
        200 => {}
        401 | 403 => return Err(ToolError::Denied),
        400 | 404 | 405 | 406 | 415 => return Err(ToolError::Unavailable),
        _ => return Err(lost),
    }
    let mime = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(';').next())
        .unwrap_or("")
        .trim();
    let reply: Value = if mime.eq_ignore_ascii_case("application/json") {
        serde_json::from_slice(&response.into_body().collect().await.map_err(|_| lost)?)
            .map_err(|_| lost)?
    } else if mime.eq_ignore_ascii_case("text/event-stream") {
        read_stream(response.into_body()).await.map_err(|_| lost)?
    } else {
        return Err(lost);
    };
    Ok(reply)
}

impl Ready<'_> {
    async fn rpc(self, method: &str, mut params: Value, headers: HeaderMap) -> Result<Value> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed).to_string();
        params["_meta"] = json!({"io.modelcontextprotocol/protocolVersion":VERSION,"io.modelcontextprotocol/clientCapabilities":{}});
        let request = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
        let lost = if method == "tools/call" {
            ToolError::Unknown
        } else {
            ToolError::Unavailable
        };
        let mut reply = match self {
            Self::Http { client, url } => http(client, url, &request, headers, lost).await?,
            Self::Stdio(ready) => ready.exchange(request).await.map_err(|_| lost)?,
        };
        if reply["jsonrpc"] != "2.0" || reply["id"] != id {
            return Err(lost);
        }
        if reply.get("error").is_some() {
            return Err(
                if reply["error"]["code"].is_i64() && reply.get("result").is_none() {
                    ToolError::Failed
                } else {
                    lost
                },
            );
        }
        if reply["result"]["resultType"] != "complete" {
            return Err(lost);
        }
        Ok(reply["result"].take())
    }

    pub(in crate::tools) async fn call(
        self,
        name: &str,
        args: &Value,
        headers: HeaderMap,
        output: Option<&jsonschema::Validator>,
    ) -> Result<Value> {
        let mut result = self
            .rpc("tools/call", json!({"name":name,"arguments":args}), headers)
            .await?;
        match result.get("isError") {
            Some(Value::Bool(true)) => return Err(ToolError::Failed),
            Some(Value::Bool(false)) | None => {}
            _ => return Err(ToolError::Invalid),
        }
        if let Some(validator) = output
            && !result
                .get("structuredContent")
                .is_some_and(|data| validator.is_valid(data))
        {
            return Err(ToolError::Invalid);
        }
        if let Some(data) = result.get_mut("structuredContent") {
            return Ok(data.take());
        }
        let parts = result["content"].as_array().ok_or(ToolError::Invalid)?;
        if let [part] = parts.as_slice()
            && part["type"] == "text"
        {
            return part["text"]
                .as_str()
                .map(Value::from)
                .ok_or(ToolError::Invalid);
        }
        Ok(result["content"].take())
    }
}

impl Remote {
    pub(in crate::tools) fn binding(&self) -> Value {
        let target = match &self.transport {
            Transport::Http { client, url } => {
                let name = match client {
                    Client::Named(name) => Some(name),
                    Client::System(_) => None,
                };
                json!(["http", url, name])
            }
            Transport::Stdio(endpoint) => endpoint.binding(),
        };
        json!(["mcp", VERSION, target, self.description])
    }

    pub(in crate::tools) async fn reserve<'a>(
        &'a self,
        resources: &'a Resources,
    ) -> Result<Ready<'a>> {
        Ok(match &self.transport {
            Transport::Http { client, url } => Ready::Http {
                url,
                client: match client {
                    Client::Named(name) => &resources.shared.http_clients[name],
                    Client::System(client) => client,
                },
            },
            Transport::Stdio(endpoint) => Ready::Stdio(
                endpoint
                    .reserve()
                    .await
                    .map_err(|_| ToolError::Unavailable)?,
            ),
        })
    }

    pub(in crate::tools) async fn shutdown(&self) {
        if let Transport::Stdio(endpoint) = &self.transport {
            endpoint.shutdown().await;
        }
    }

    pub(in crate::tools) async fn discover(
        &self,
        resources: &Resources,
        id: &str,
        name: &str,
    ) -> Result<Contract> {
        let mut params = json!({});
        for _ in 0..64 {
            let mut list = self
                .reserve(resources)
                .await?
                .rpc("tools/list", params.clone(), HeaderMap::new())
                .await?;
            for tool in list["tools"].as_array_mut().ok_or(ToolError::Invalid)? {
                if tool["name"] != name {
                    continue;
                }
                if tool["inputSchema"]["type"] != "object" {
                    return Err(ToolError::Invalid);
                }
                let schema = tool["inputSchema"].take();
                let description = self
                    .description
                    .as_deref()
                    .or_else(|| tool["description"].as_str());
                let mirrors = match self.transport {
                    Transport::Http { .. } => Mirrors::parse(&schema)?,
                    Transport::Stdio(_) => Mirrors::default(),
                };
                let mut contract = Contract::from(
                    agent::tools::Input::new(id, schema, description)
                        .map_err(|_| ToolError::Invalid)?,
                );
                contract.mirrors = mirrors;
                contract.output = tool
                    .get("outputSchema")
                    .map(inference::llm::compile_schema)
                    .transpose()
                    .map_err(|_| ToolError::Invalid)?;
                let mut digest = Sha256::new();
                digest.update(contract.input.definition.to_string());
                digest.update(tool["outputSchema"].to_string());
                contract.mcp_signature = Some(format!("{:x}", digest.finalize()));
                return Ok(contract);
            }
            let cursor = list["nextCursor"].as_str().ok_or(ToolError::Unavailable)?;
            if params["cursor"] == cursor {
                return Err(ToolError::Invalid);
            }
            params["cursor"] = cursor.into();
        }
        Err(ToolError::Invalid)
    }
}
async fn read_stream(mut body: ResponseStream) -> Result<Value> {
    let mut decoder = SseDecoder::default();
    while let Some(bytes) = body.chunk().await.map_err(|_| ToolError::Invalid)? {
        for byte in bytes {
            if let Some(data) = decoder.push(byte) {
                let reply: Value = serde_json::from_slice(&data).map_err(|_| ToolError::Invalid)?;
                if reply.get("id").is_none()
                    && reply["jsonrpc"] == "2.0"
                    && reply["method"]
                        .as_str()
                        .is_some_and(|s| s.starts_with("notifications/"))
                {
                    continue;
                }
                return Ok(reply);
            }
        }
    }
    Err(ToolError::Invalid)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mirrors_nested_primitives_without_header_injection() {
        let mut schema = json!({"properties":{
            "outer":{"type":"object","properties":{
                "value":{"type":"string","x-mcp-header":"Key"},
                "count":{"type":"integer","x-mcp-header":"Count"}
            }},
            "enabled":{"type":"boolean","x-mcp-header":"Flag"}
        }});
        let mirrors = Mirrors::parse(&schema).unwrap();
        let value = " hello\r\nПривет";
        let headers = mirrors
            .headers(&json!({"outer":{"value":value},"enabled":false}))
            .unwrap();
        assert_eq!(headers.len(), 2);
        assert_eq!(headers["mcp-param-flag"], "false");
        assert!(super::super::matches_name(
            headers["mcp-param-key"].to_str().unwrap(),
            value
        ));
        assert!(
            mirrors
                .headers(&json!({"outer":{"count":9007199254740992i64}}))
                .is_err()
        );
        for invalid in ["kEy", "a\n", ""] {
            schema["properties"]["enabled"]["x-mcp-header"] = invalid.into();
            assert!(Mirrors::parse(&schema).is_err());
        }
    }
}
