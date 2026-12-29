use crate::{Limits, RequestLimits, websocket::Upgrade};
use axum::http::{HeaderMap, Method, Response, StatusCode, Uri};
use serde::Deserialize;
use std::{collections::BTreeMap, net::SocketAddr, sync::Arc};

/// The application owns the module, credentials and publication state behind a route.
pub trait Dispatch: Clone + Send + Sync + 'static {
    type Module: Send + Sync;
    type Clients: Send + Sync;
    type Mcp: Send + Sync;
    type Publication: Send + Sync;
    type Handler: Send;
    type Stream: Send;

    fn serves_artifacts(publication: &Self::Publication) -> bool;
    fn authorize(
        name: &str,
        clients: Option<&Self::Clients>,
        headers: &mut HeaderMap,
    ) -> Option<Self::Handler>;
    fn call_route(
        &self,
        server: &HttpServer<Self>,
        handler: Option<Self::Handler>,
        request: HttpRequest,
    ) -> impl Future<Output = Result<Response<ReplyBody<Self::Stream>>, StatusCode>> + Send;
    fn next_frame(stream: &mut Self::Stream) -> impl Future<Output = Option<Vec<u8>>> + Send;
}

pub struct HttpServer<D: Dispatch> {
    pub id: String,
    pub listen: SocketAddr,
    pub module: Option<Arc<D::Module>>,
    pub limits: Limits,
    pub routes: BTreeMap<String, PathRoutes<D>>,
    pub mounts: BTreeMap<String, Static>,
}

pub struct PathRoutes<D: Dispatch> {
    pub a2a: Option<A2aRoute<D::Publication>>,
    pub mcp: Option<D::Mcp>,
    pub endpoints: Vec<Endpoint<D::Clients>>,
    pub websocket: Option<WebSocket<D::Clients>>,
    pub openapi: Option<Format>,
}

impl<D: Dispatch> Default for PathRoutes<D> {
    fn default() -> Self {
        Self {
            a2a: None,
            mcp: None,
            endpoints: Vec::new(),
            websocket: None,
            openapi: None,
        }
    }
}

impl<D: Dispatch> PathRoutes<D> {
    pub fn endpoint(&self, method: &Method) -> Option<&Endpoint<D::Clients>> {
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

pub struct Endpoint<Clients> {
    pub method: Method,
    pub path: String,
    pub handler: String,
    pub limits: RequestLimits,
    pub clients: Option<Clients>,
}

pub struct WebSocket<Clients> {
    pub path: String,
    pub handler: String,
    pub clients: Option<Clients>,
    pub max_sessions: usize,
    pub max_message_bytes: usize,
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

pub enum A2aRoute<Publication> {
    Card(String),
    Rpc(Publication),
}

pub struct HttpRequest {
    pub method: Method,
    pub uri: Uri,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
    pub upgrade: Option<Upgrade>,
    pub params: Vec<(String, String)>,
}

pub enum ReplyBody<S> {
    Bytes(Vec<u8>),
    Stream(S),
    File(Arc<volume::Volume>, String),
}
