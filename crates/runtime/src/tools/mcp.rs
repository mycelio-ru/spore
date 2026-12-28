use super::{Access, ExecutionContext, Resources, Selection};
use crate::http::{HttpRequest, Reply, ReplyBody};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use spore_http::http::{HeaderMap, Response, StatusCode, header};

pub(super) mod client;
mod stdio;
pub(super) use client::{Connection, Remote};

const VERSION: &str = "2026-07-28";

fn header_value<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

fn matches_name(header: &str, name: &str) -> bool {
    if let Some(encoded) = header
        .strip_prefix("=?base64?")
        .and_then(|s| s.strip_suffix("?="))
    {
        STANDARD
            .decode(encoded)
            .is_ok_and(|bytes| bytes == name.as_bytes())
    } else {
        header == name
    }
}

fn response(status: StatusCode, id: Option<&Value>, mut body: Value) -> Reply {
    body["jsonrpc"] = "2.0".into();
    if let Some(id) = id {
        body["id"] = id.clone();
    }
    Ok(Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::CACHE_CONTROL, "no-store")
        .body(ReplyBody::Bytes(body.to_string().into_bytes()))
        .unwrap())
}

impl crate::Runtime {
    pub(crate) async fn serve_mcp(
        &self,
        route: &crate::config::http::McpRoute,
        caller: &Access,
        request: HttpRequest,
        resources: &Resources,
        stop: &tokio::sync::watch::Sender<bool>,
    ) -> Reply {
        let headers = &request.headers;
        let accepts = |mime: &str| {
            headers
                .get_all(header::ACCEPT)
                .iter()
                .filter_map(|v| v.to_str().ok())
                .flat_map(|s| s.split(','))
                .any(|s| {
                    s.split(';')
                        .next()
                        .unwrap()
                        .trim()
                        .eq_ignore_ascii_case(mime)
                })
        };
        if !accepts("application/json") || !accepts("text/event-stream") {
            return Err(StatusCode::NOT_ACCEPTABLE);
        }
        let Ok(mut rpc) = serde_json::from_slice::<Value>(&request.body) else {
            return response(
                StatusCode::BAD_REQUEST,
                None,
                json!({"error":{"code":-32700,"message":"Parse error"}}),
            );
        };
        let id = rpc["id"].clone();
        if rpc["jsonrpc"] != "2.0"
            || !rpc["method"].is_string()
            || !(id.is_string() || id.is_i64() || id.is_u64())
        {
            return response(
                StatusCode::BAD_REQUEST,
                None,
                json!({"error":{"code":-32600,"message":"Invalid request"}}),
            );
        }
        let invalid = |code: i32, message: &str| {
            response(
                StatusCode::BAD_REQUEST,
                Some(&id),
                json!({"error":{"code":code,"message":message}}),
            )
        };
        let mismatch = || invalid(-32020, "Header mismatch");
        let params = rpc["params"].take();
        let method = rpc["method"].as_str().unwrap();
        let meta = &params["_meta"];
        let Some(version) = header_value(headers, "mcp-protocol-version") else {
            return mismatch();
        };
        if meta["io.modelcontextprotocol/protocolVersion"] != version
            || header_value(headers, "mcp-method") != Some(method)
            || headers.keys().any(|h| h.as_str().starts_with("mcp-param-"))
        {
            return mismatch();
        }
        if version != VERSION {
            return response(
                StatusCode::BAD_REQUEST,
                Some(&id),
                json!({"error":{"code":-32022,"message":"Unsupported protocol version","data":{"supported":[VERSION],"requested":version}}}),
            );
        }
        if !meta["io.modelcontextprotocol/clientCapabilities"].is_object() {
            return invalid(-32602, "Invalid params");
        }
        let permitted = |name: &str| {
            route.tools.contains(name)
                && caller.enforce("tool", name, "view")
                && caller.enforce("tool", name, "call")
        };
        let mut result = match method {
            "server/discover" => json!({
                "supportedVersions":[VERSION],"capabilities":{"tools":{}},
                "_meta":{"io.modelcontextprotocol/serverInfo":{"name":"spore","version":env!("CARGO_PKG_VERSION")}}
            }),
            "tools/list" => {
                if params.get("cursor").is_some() {
                    return invalid(-32602, "Invalid cursor");
                }
                let tools: Vec<_> = route
                    .tools
                    .iter()
                    .filter(|id| permitted(id))
                    .map(|id| {
                        let tool = &self.config.tools[id];
                        let hints = tool.annotations;
                        let mut definition = tool
                            .local_definition()
                            .expect("local MCP publication")
                            .clone();
                        definition["inputSchema"]["type"] = "object".into();
                        definition["annotations"] = json!({
                            "readOnlyHint":hints.read_only,
                            "destructiveHint":hints.destructive(),
                            "openWorldHint":hints.open_world
                        });
                        definition
                    })
                    .collect();
                json!({"tools":tools})
            }
            "tools/call" => {
                let Some(name) = params["name"].as_str() else {
                    return invalid(-32602, "Invalid params");
                };
                if !header_value(headers, "mcp-name").is_some_and(|s| matches_name(s, name)) {
                    return mismatch();
                }
                if !permitted(name) {
                    return invalid(-32602, "Unknown tool");
                }
                let args = match params.get("arguments") {
                    Some(value) if value.is_object() => value.clone(),
                    None => json!({}),
                    _ => return invalid(-32602, "Invalid arguments"),
                };
                let allowed = Selection::Instance(route.tools.clone());
                let calls = self.tool_calls(allowed, resources, &stop.subscribe());
                let ctx = ExecutionContext::root(caller.clone());
                match ctx
                    .run(calls.call(name, args, None))
                    .await
                    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
                {
                    Ok(output) => {
                        let value = output.value;
                        let text = value
                            .as_str()
                            .map(str::to_owned)
                            .unwrap_or_else(|| value.to_string());
                        json!({"isError":false,"content":[{"type":"text","text":text}],"structuredContent":value})
                    }
                    Err(error) => {
                        json!({"isError":true,"content":[{"type":"text","text":error.code}]})
                    }
                }
            }
            _ => {
                return response(
                    StatusCode::NOT_FOUND,
                    Some(&id),
                    json!({"error":{"code":-32601,"message":"Method not found"}}),
                );
            }
        };
        result["resultType"] = "complete".into();
        response(StatusCode::OK, Some(&id), json!({"result":result}))
    }
}
