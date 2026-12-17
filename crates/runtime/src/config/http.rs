mod client;
pub use client::HttpClient;
pub(super) use client::clients;
pub(crate) use client::headers;

use super::FsVolume;
use crate::module::Module;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, de::DeserializeOwned};
use spore_http::{
    Limits, RequestLimits,
    http::{Method, uri::PathAndQuery},
};
use std::{
    collections::{BTreeMap, HashSet},
    net::SocketAddr,
    sync::Arc,
    time::Duration,
};
use toml::Table;

pub struct HttpServer {
    pub id: String,
    pub listen: SocketAddr,
    pub module: Option<Arc<Module>>,
    pub limits: Limits,
    pub routes: BTreeMap<String, PathRoutes>,
    pub mounts: BTreeMap<String, Static>,
}

#[derive(Default)]
pub struct PathRoutes {
    pub endpoints: Vec<Endpoint>,
    pub websocket: Option<WebSocket>,
    pub openapi: Option<Format>,
}

impl PathRoutes {
    pub fn endpoint(&self, method: &Method) -> Option<&Endpoint> {
        self.endpoints
            .iter()
            .find(|e| e.method == method)
            .or_else(|| {
                if method == Method::HEAD {
                    self.endpoints.iter().find(|e| e.method == Method::GET)
                } else {
                    None
                }
            })
    }
}

pub struct Endpoint {
    pub method: Method,
    pub path: String,
    pub handler: String,
    pub limits: RequestLimits,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WebSocket {
    pub path: String,
    pub handler: String,
    #[serde(default = "sessions")]
    pub max_sessions: usize,
    #[serde(default = "message_bytes")]
    pub max_message_bytes: usize,
}

fn sessions() -> usize {
    16
}
fn message_bytes() -> usize {
    1_048_576
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Static {
    pub path: String,
    pub volume: String,
    #[serde(default = "index")]
    pub index: String,
    pub fallback: Option<String>,
}

fn index() -> String {
    "index.html".into()
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Json,
    Yaml,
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
    method: String,
    path: String,
    handler: String,
    timeout_ms: Option<u64>,
    max_request_bytes: Option<usize>,
}

fn decode<T: DeserializeOwned>(table: Table, section: &str) -> Result<T> {
    toml::Value::Table(table)
        .try_into()
        .with_context(|| format!("[[{section}]]"))
}

fn timeout(ms: Option<u64>, default: Duration) -> Result<Duration> {
    let value = ms.map(Duration::from_millis).unwrap_or(default);
    ensure!(
        !value.is_zero() && tokio::time::Instant::now().checked_add(value).is_some(),
        "invalid timeout_ms"
    );
    Ok(value)
}

// Equivalent captures share an Axum route even when different methods name their parameters differently.
fn route_key(path: &str, captures: bool) -> Result<String> {
    ensure!(
        path.starts_with('/') && !path.contains(['?', '#']) && path.parse::<PathAndQuery>().is_ok(),
        "invalid HTTP path '{path}'"
    );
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
                .with_context(|| format!("invalid parameter in '{path}'"))?;
            ensure!(
                names.insert(name),
                "repeated parameter '{name}' in '{path}'"
            );
            // matchit 0.8.4 normalizes captures to a single letter and panics on the 26th.
            ensure!(
                names.len() <= 25,
                "too many parameters in '{path}' (maximum 25)"
            );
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
) -> Result<Vec<Arc<HttpServer>>> {
    let mut ids = HashSet::new();
    let mut servers = Vec::new();
    for table in entries {
        let config: ServerDeclaration = decode(table, "http-server")?;
        ensure!(!config.id.trim().is_empty(), "empty http-server id");
        let id = config.id.clone();
        ensure!(ids.insert(id.clone()), "duplicate http-server '{id}'");
        let server = config
            .resolve(modules, volumes)
            .with_context(|| format!("http-server '{id}'"))?;
        servers.push(Arc::new(server));
    }
    Ok(servers)
}

impl ServerDeclaration {
    fn resolve(
        self,
        modules: &BTreeMap<String, Arc<Module>>,
        volumes: &BTreeMap<String, FsVolume>,
    ) -> Result<HttpServer> {
        let defaults = Limits::default();
        let limits = Limits {
            timeout: timeout(self.timeout_ms, defaults.timeout)?,
            max_in_flight: self.max_in_flight.unwrap_or(defaults.max_in_flight),
            max_request_bytes: self.max_request_bytes.unwrap_or(defaults.max_request_bytes),
        };
        ensure!(
            (1..=tokio::sync::Semaphore::MAX_PERMITS).contains(&limits.max_in_flight),
            "invalid max_in_flight"
        );
        ensure!(
            limits.max_request_bytes > 0,
            "max_request_bytes must be positive"
        );
        let module = self
            .module
            .map(|name| {
                modules
                    .get(&name)
                    .cloned()
                    .with_context(|| format!("unknown module '{name}'"))
            })
            .transpose()?;
        let mut routes: BTreeMap<String, PathRoutes> = BTreeMap::new();
        for table in self.endpoint {
            decode::<EndpointDeclaration>(table, "http-server.endpoint")?.register(
                &mut routes,
                module.is_some(),
                limits,
            )?;
        }
        for table in self.websocket {
            decode::<WebSocket>(table, "http-server.websocket")?
                .register(&mut routes, module.is_some())?;
        }
        let mut mounts = BTreeMap::new();
        for table in self.mounts {
            let mount: Static = decode(table, "http-server.static")?;
            ensure!(
                volumes.contains_key(&mount.volume),
                "unknown volume '{}' for '{}'",
                mount.volume,
                mount.path
            );
            volume::Volume::validate(&mount.index).context("invalid http-server.static.index")?;
            if let Some(file) = &mount.fallback {
                volume::Volume::validate(file).context("invalid http-server.static.fallback")?;
            }
            let key = prefix(&mount.path)?;
            ensure!(
                !mounts.contains_key(&key),
                "duplicate static prefix '{}'",
                mount.path
            );
            mounts.insert(key, mount);
        }
        ensure!(
            self.openapi.len() <= 1,
            "multiple [[http-server.openapi]] entries"
        );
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
    ) -> Result<()> {
        ensure!(has_module, "endpoint '{}' requires module", self.path);
        ensure!(
            !self.handler.trim().is_empty(),
            "endpoint '{}' requires handler",
            self.path
        );
        let method =
            Method::from_bytes(self.method.as_bytes()).context("invalid endpoint method")?;
        ensure!(
            matches!(
                method,
                Method::GET
                    | Method::HEAD
                    | Method::POST
                    | Method::PUT
                    | Method::PATCH
                    | Method::DELETE
                    | Method::OPTIONS
            ),
            "unsupported method '{method}' for '{}'",
            self.path
        );
        let policy = RequestLimits {
            timeout: timeout(self.timeout_ms, limits.timeout)?,
            max_request_bytes: self.max_request_bytes.unwrap_or(limits.max_request_bytes),
        };
        ensure!(
            policy.timeout <= limits.timeout,
            "{}: timeout_ms exceeds server limit",
            self.path
        );
        ensure!(
            policy.max_request_bytes > 0 && policy.max_request_bytes <= limits.max_request_bytes,
            "{}: max_request_bytes outside server limit",
            self.path
        );
        let group = routes.entry(route_key(&self.path, true)?).or_default();
        ensure!(
            !group.endpoints.iter().any(|e| e.method == method),
            "duplicate route {method} '{}'",
            self.path
        );
        group.endpoints.push(Endpoint {
            method,
            path: self.path,
            handler: self.handler,
            limits: policy,
        });
        Ok(())
    }
}

impl WebSocket {
    fn register(self, routes: &mut BTreeMap<String, PathRoutes>, has_module: bool) -> Result<()> {
        ensure!(has_module, "websocket '{}' requires module", self.path);
        ensure!(
            !self.handler.trim().is_empty(),
            "websocket '{}' requires handler",
            self.path
        );
        ensure!(
            (1..=tokio::sync::Semaphore::MAX_PERMITS).contains(&self.max_sessions)
                && self.max_message_bytes > 0,
            "invalid websocket limits for '{}'",
            self.path
        );
        let group = routes.entry(route_key(&self.path, true)?).or_default();
        ensure!(
            group.websocket.is_none(),
            "duplicate websocket '{}'",
            self.path
        );
        group.websocket = Some(self);
        Ok(())
    }
}

impl OpenApi {
    fn register(self, routes: &mut BTreeMap<String, PathRoutes>) -> Result<()> {
        let base = prefix(&self.path)?;
        ensure!(!self.format.is_empty(), "empty http-server.openapi.format");
        for (i, format) in self.format.iter().enumerate() {
            ensure!(
                !self.format[..i].contains(format),
                "duplicate http-server.openapi.format"
            );
            if !self.enabled {
                continue;
            }
            let ext = match format {
                Format::Yaml => "yaml",
                Format::Json => "json",
            };
            let path = format!("{base}/openapi.{ext}");
            ensure!(
                !routes
                    .iter()
                    .any(|(key, group)| covers(key, &path)
                        && group.endpoint(&Method::HEAD).is_some()),
                "OpenAPI route conflicts with '{path}'"
            );
            routes.entry(path).or_default().openapi = Some(*format);
        }
        Ok(())
    }
}
