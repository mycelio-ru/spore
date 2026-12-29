mod a2a;
pub(super) use a2a::Exposure;
use access::AccessManager;

pub use http::application::{Format, Static};
pub use runtime::http::{Clients, Endpoint, HttpServer, McpRoute, PathRoutes, WebSocket};
mod client;
pub use client::HttpClient;
pub(super) use client::clients;

use super::FsVolume;
use crate::errors::{Error, Result};
use http::{
    Limits, RequestLimits,
    http::{Method, uri::PathAndQuery},
};
use runtime::module::Module;
use serde::{Deserialize, de::DeserializeOwned};
use std::{
    collections::{BTreeMap, HashSet},
    net::SocketAddr,
    sync::Arc,
    time::Duration,
};
use toml::Table;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Client {
    principal: String,
    token: String,
}

fn resolve_clients(items: Vec<Client>, access: &AccessManager, kind: &str) -> Result<Clients> {
    let mut clients = Vec::new();
    for Client { principal, token } in items {
        if !(!token.is_empty()
            && token.bytes().all(|b| b.is_ascii_graphic())
            && !clients.iter().any(|(s, _)| s == &token))
        {
            return Err(Error::Token(format!("invalid or duplicate {kind} token")));
        };
        clients.push((
            token,
            access
                .principal(&principal)
                .ok_or_else(|| Error::Principal(format!("unknown principal '{principal}'")))?,
        ));
    }
    if clients.is_empty() {
        return Err(Error::Clients(format!(
            "{kind} publication requires clients"
        )));
    }
    Ok(Clients::new(clients))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Mcp {
    id: String,
    http_server: String,
    path: String,
    tools: Vec<String>,
    clients: Vec<Client>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WebSocketDeclaration {
    path: String,
    handler: String,
    clients: Option<Vec<Client>>,
    #[serde(default = "sessions")]
    max_sessions: usize,
    #[serde(default = "message_bytes")]
    max_message_bytes: usize,
}

fn sessions() -> usize {
    16
}
fn message_bytes() -> usize {
    1_048_576
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OpenApi {
    #[serde(default)]
    enabled: bool,
    #[serde(default = "root")]
    path: String,
    #[serde(default = "formats")]
    format: Vec<Format>,
}

fn root() -> String {
    "/".into()
}
fn formats() -> Vec<Format> {
    vec![Format::Yaml, Format::Json]
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ServerDeclaration {
    id: String,
    listen: SocketAddr,
    module: Option<String>,
    timeout_ms: Option<u64>,
    max_request_bytes: Option<usize>,
    max_in_flight: Option<usize>,
    #[serde(default)]
    endpoint: Vec<Table>,
    #[serde(default)]
    websocket: Vec<Table>,
    #[serde(rename = "static", default)]
    mounts: Vec<Table>,
    #[serde(default)]
    openapi: Vec<Table>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EndpointDeclaration {
    clients: Option<Vec<Client>>,
    method: String,
    path: String,
    handler: String,
    timeout_ms: Option<u64>,
    max_request_bytes: Option<usize>,
}

fn decode<T: DeserializeOwned>(table: Table, section: &str) -> Result<T> {
    toml::Value::Table(table)
        .try_into()
        .map_err(|source| Error::HttpSection(format!("[[{section}]]"), Box::new(source)))
}

fn timeout(ms: Option<u64>, default: Duration) -> Result<Duration> {
    let value = ms.map(Duration::from_millis).unwrap_or(default);
    if !(!value.is_zero() && tokio::time::Instant::now().checked_add(value).is_some()) {
        return Err(Error::HttpTimeout);
    }
    Ok(value)
}

// Equivalent captures share an Axum route even when different methods name their parameters differently.
fn route_key(path: &str, captures: bool) -> Result<String> {
    if !(path.starts_with('/')
        && !path.contains(['?', '#'])
        && path.parse::<PathAndQuery>().is_ok())
    {
        return Err(Error::Path(format!("invalid HTTP path '{path}'")));
    };
    let mut names = HashSet::new();
    let mut segments = Vec::new();
    for (i, segment) in path.split('/').enumerate() {
        if segment.contains(['{', '}']) {
            let name = segment
                .strip_prefix('{')
                .and_then(|s| s.strip_suffix('}'))
                .filter(|s| !s.is_empty() && !s.contains(['{', '}']) && !s.starts_with('*'));
            let name = name
                .filter(|_| captures)
                .ok_or_else(|| Error::Parameter(format!("invalid parameter in '{path}'")))?;
            if !names.insert(name) {
                return Err(Error::RepeatedParameter(format!(
                    "repeated parameter '{name}' in '{path}'"
                )));
            }
            // matchit 0.8.4 normalizes captures to a single letter and panics on the 26th.
            if names.len() > 25 {
                return Err(Error::TooManyParameters(format!(
                    "too many parameters in '{path}' (maximum 25)"
                )));
            }
            segments.push(format!("{{p{i}}}"));
        } else {
            segments.push(segment.to_owned());
        }
    }
    Ok(segments.join("/"))
}

fn prefix(path: &str) -> Result<String> {
    route_key(path, false)?;
    Ok(path.trim_end_matches('/').to_owned())
}

fn covers(template: &str, literal: &str) -> bool {
    let mut actual = literal.split('/');
    template.split('/').all(|p| {
        actual
            .next()
            .is_some_and(|s| p == s || (p.starts_with('{') && !s.is_empty()))
    }) && actual.next().is_none()
}

pub(super) fn servers(
    entries: Vec<Table>,
    modules: &BTreeMap<String, Arc<Module>>,
    volumes: &BTreeMap<String, FsVolume>,
    agents: &BTreeMap<String, super::AgentConfig>,
    exposures: BTreeMap<String, Vec<Exposure>>,
    access: &AccessManager,
    publications: Vec<Mcp>,
    tools: &runtime::tools::Registry,
) -> Result<Vec<Arc<HttpServer>>> {
    let mut ids = HashSet::new();
    let mut servers = Vec::new();
    for table in entries {
        let config: ServerDeclaration = decode(table, "http-server")?;
        if config.id.trim().is_empty() {
            return Err(Error::ServerId);
        }
        let id = config.id.clone();
        if !ids.insert(id.clone()) {
            return Err(Error::DuplicateServer(format!(
                "duplicate http-server '{id}'"
            )));
        }
        let server = config.resolve(modules, volumes, access).map_err(|source| {
            Error::ServerConfig(format!("http-server '{id}'"), Box::new(source))
        })?;
        servers.push(server);
    }
    for (id, list) in exposures {
        for expose in list {
            expose
                .register(&mut servers, &id, &agents[&id], access)
                .map_err(|source| {
                    Error::Expose(format!("agent '{id}' expose"), Box::new(source))
                })?;
        }
    }
    ids.clear();
    for Mcp {
        id,
        http_server,
        path,
        tools: names,
        clients,
    } in publications
    {
        if !(!id.trim().is_empty() && ids.insert(id.clone())) {
            return Err(Error::McpId(format!("empty or duplicate mcp id '{id}'")));
        }
        let server = servers
            .iter_mut()
            .find(|s| s.id == http_server)
            .ok_or_else(|| {
                Error::McpServer(format!(
                    "unknown http-server '{http_server}' for mcp '{id}'"
                ))
            })?;
        route_key(&path, false)?;
        if !(!server.routes.keys().any(|key| covers(key, &path))
            && !server.mounts.keys().any(|key| {
                path.strip_prefix(key)
                    .is_some_and(|tail| tail.is_empty() || tail.starts_with('/'))
            }))
        {
            return Err(Error::McpConflict(format!(
                "MCP route conflicts with '{path}'"
            )));
        };
        if names.is_empty() {
            return Err(Error::McpTools(format!("mcp '{id}' requires tools")));
        }
        ::agent::tools::validate_names(
            &names,
            |name| tools.contains_key(name),
            &format!("mcp '{id}'"),
        )?;
        for name in &names {
            let schema = tools[name].publication_schema().map_err(|source| {
                Error::McpSchema(format!("MCP tool '{name}'"), Box::new(source))
            })?;
            if !(schema.get("type").is_none_or(|t| t == "object")) {
                return Err(Error::McpObject(format!(
                    "MCP tool '{name}' requires object arguments"
                )));
            }
        }
        server.routes.entry(path).or_default().mcp = Some(McpRoute {
            tools: Arc::new(names.into_iter().collect()),
            clients: resolve_clients(clients, access, "MCP")?,
        });
    }
    Ok(servers.into_iter().map(Arc::new).collect())
}

impl ServerDeclaration {
    fn resolve(
        self,
        modules: &BTreeMap<String, Arc<Module>>,
        volumes: &BTreeMap<String, FsVolume>,
        access: &AccessManager,
    ) -> Result<HttpServer> {
        let defaults = Limits::default();
        let limits = Limits {
            timeout: timeout(self.timeout_ms, defaults.timeout)?,
            max_in_flight: self.max_in_flight.unwrap_or(defaults.max_in_flight),
            max_request_bytes: self.max_request_bytes.unwrap_or(defaults.max_request_bytes),
        };
        if !(1..=tokio::sync::Semaphore::MAX_PERMITS).contains(&limits.max_in_flight) {
            return Err(Error::Inflight);
        }
        if limits.max_request_bytes == 0 {
            return Err(Error::RequestLimit);
        }
        let module = self
            .module
            .map(|name| {
                modules
                    .get(&name)
                    .cloned()
                    .ok_or_else(|| Error::HttpModule(format!("unknown module '{name}'")))
            })
            .transpose()?;
        if let Some(module) = &module {
            use runtime::module::Capability;
            if !(self.endpoint.is_empty() && self.websocket.is_empty()
                || module.js.enabled(Capability::Bytes))
            {
                return Err(Error::HttpJs);
            };
            if !(self.websocket.is_empty() || module.js.enabled(Capability::Websocket)) {
                return Err(Error::WebsocketJs);
            }
        }
        let mut routes: BTreeMap<String, PathRoutes> = BTreeMap::new();
        for table in self.endpoint {
            decode::<EndpointDeclaration>(table, "http-server.endpoint")?.register(
                &mut routes,
                module.is_some(),
                limits,
                access,
            )?;
        }
        for table in self.websocket {
            decode::<WebSocketDeclaration>(table, "http-server.websocket")?.register(
                &mut routes,
                module.is_some(),
                access,
            )?;
        }
        let mut mounts = BTreeMap::new();
        for table in self.mounts {
            let mount: Static = decode(table, "http-server.static")?;
            if !volumes.contains_key(&mount.volume) {
                return Err(Error::HttpVolume(format!(
                    "unknown volume '{}' for '{}'",
                    mount.volume, mount.path
                )));
            }
            volume::Volume::validate(&mount.index)
                .map_err(|source| Error::StaticIndex(Box::new(source)))?;
            if let Some(file) = &mount.fallback {
                volume::Volume::validate(file)
                    .map_err(|source| Error::StaticFallback(Box::new(source)))?;
            }
            let key = prefix(&mount.path)?;
            if mounts.contains_key(&key) {
                return Err(Error::DuplicateStatic(format!(
                    "duplicate static prefix '{}'",
                    mount.path
                )));
            }
            mounts.insert(key, mount);
        }
        if self.openapi.len() > 1 {
            return Err(Error::DuplicateOpenApi);
        }
        for table in self.openapi {
            decode::<OpenApi>(table, "http-server.openapi")?.register(&mut routes)?;
        }
        Ok(HttpServer {
            id: self.id,
            listen: self.listen,
            module,
            limits,
            routes,
            mounts,
        })
    }
}

impl EndpointDeclaration {
    fn register(
        self,
        routes: &mut BTreeMap<String, PathRoutes>,
        has_module: bool,
        limits: Limits,
        access: &AccessManager,
    ) -> Result<()> {
        if !has_module {
            return Err(Error::EndpointModule(format!(
                "endpoint '{}' requires module",
                self.path
            )));
        }
        if self.handler.trim().is_empty() {
            return Err(Error::EndpointHandler(format!(
                "endpoint '{}' requires handler",
                self.path
            )));
        }
        let method = Method::from_bytes(self.method.as_bytes())
            .map_err(|source| Error::Method(Box::new(source)))?;
        if !(matches!(
            method,
            Method::GET
                | Method::HEAD
                | Method::POST
                | Method::PUT
                | Method::PATCH
                | Method::DELETE
                | Method::OPTIONS
        )) {
            return Err(Error::UnsupportedMethod(format!(
                "unsupported method '{method}' for '{}'",
                self.path
            )));
        };
        let policy = RequestLimits {
            timeout: timeout(self.timeout_ms, limits.timeout)?,
            max_request_bytes: self.max_request_bytes.unwrap_or(limits.max_request_bytes),
        };
        if policy.timeout > limits.timeout {
            return Err(Error::EndpointTimeout(format!(
                "{}: timeout exceeds server limit",
                self.path
            )));
        }
        if !(policy.max_request_bytes > 0 && policy.max_request_bytes <= limits.max_request_bytes) {
            return Err(Error::EndpointSize(format!(
                "{}: max_request_size outside server limit",
                self.path
            )));
        }
        let group = routes.entry(route_key(&self.path, true)?).or_default();
        if group.endpoints.iter().any(|e| e.method == method) {
            return Err(Error::DuplicateRoute(format!(
                "duplicate route {method} '{}'",
                self.path
            )));
        }
        group.endpoints.push(Endpoint {
            method,
            path: self.path,
            handler: self.handler,
            limits: policy,
            clients: self
                .clients
                .map(|list| resolve_clients(list, access, "HTTP"))
                .transpose()?,
        });
        Ok(())
    }
}

impl WebSocketDeclaration {
    fn register(
        self,
        routes: &mut BTreeMap<String, PathRoutes>,
        has_module: bool,
        access: &AccessManager,
    ) -> Result<()> {
        if !has_module {
            return Err(Error::WebsocketModule(format!(
                "websocket '{}' requires module",
                self.path
            )));
        }
        if self.handler.trim().is_empty() {
            return Err(Error::WebsocketHandler(format!(
                "websocket '{}' requires handler",
                self.path
            )));
        }
        if !((1..=tokio::sync::Semaphore::MAX_PERMITS).contains(&self.max_sessions)
            && self.max_message_bytes > 0)
        {
            return Err(Error::WebsocketLimits(format!(
                "invalid websocket limits for '{}'",
                self.path
            )));
        };
        let group = routes.entry(route_key(&self.path, true)?).or_default();
        if group.websocket.is_some() {
            return Err(Error::DuplicateWebsocket(format!(
                "duplicate websocket '{}'",
                self.path
            )));
        }
        group.websocket = Some(WebSocket {
            path: self.path,
            handler: self.handler,
            clients: self
                .clients
                .map(|list| resolve_clients(list, access, "WebSocket"))
                .transpose()?,
            max_sessions: self.max_sessions,
            max_message_bytes: self.max_message_bytes,
        });
        Ok(())
    }
}

impl OpenApi {
    fn register(self, routes: &mut BTreeMap<String, PathRoutes>) -> Result<()> {
        let base = prefix(&self.path)?;
        if self.format.is_empty() {
            return Err(Error::OpenApiFormat);
        }
        for (i, format) in self.format.iter().enumerate() {
            if self.format[..i].contains(format) {
                return Err(Error::DuplicateFormat);
            }
            if !self.enabled {
                continue;
            }
            let ext = match format {
                Format::Yaml => "yaml",
                Format::Json => "json",
            };
            let path = format!("{base}/openapi.{ext}");
            if !(!routes
                .iter()
                .any(|(key, group)| covers(key, &path) && group.endpoint(&Method::HEAD).is_some()))
            {
                return Err(Error::OpenApiConflict(format!(
                    "OpenAPI route conflicts with '{path}'"
                )));
            };
            routes.entry(path).or_default().openapi = Some(*format);
        }
        Ok(())
    }
}
