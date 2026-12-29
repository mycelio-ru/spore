use crate::Result;
use crate::{
    Runtime,
    bindings::{self, ChannelAccess, Resources},
    executor::Executor,
    instance::InstanceId,
    module::Module,
};
pub use http::application::HttpRequest;
use http::http::{HeaderMap, Method, Response, StatusCode, header};
pub(crate) use http::service_url;
use std::{cell::RefCell, rc::Rc, sync::Arc};
use tokio::sync::{mpsc, oneshot, watch};
pub type ReplyBody = http::application::ReplyBody<ReplyStream>;

pub use agent::registry::a2a::ReplyStream;
pub(crate) type Reply = Result<Response<ReplyBody>, StatusCode>;

pub struct HttpHandler {
    name: String,
    access: Option<crate::access::Access>,
}

impl HttpHandler {
    /// Authenticate before accepting a request body or reserving a WebSocket session.
    pub fn authorize(
        name: &str,
        clients: Option<&Clients>,
        headers: &mut HeaderMap,
    ) -> Option<Self> {
        let access = match clients {
            Some(clients) => {
                let access = clients.authenticate(headers)?.clone();
                headers.remove(header::AUTHORIZATION);
                Some(access)
            }
            None => None,
        };
        Some(Self {
            name: name.to_owned(),
            access,
        })
    }
}

enum Target {
    Module(Arc<Module>, HttpHandler),
    Publication(String),
}

pub(crate) struct Invocation {
    target: Target,
    request: HttpRequest,
    stop: watch::Sender<bool>,
    reply: oneshot::Sender<Reply>,
}

#[derive(Clone)]
pub struct Dispatcher(mpsc::Sender<Invocation>);

impl http::application::Dispatch for Dispatcher {
    type Module = Module;
    type Clients = Clients;
    type Mcp = McpRoute;
    type Publication = Publication;
    type Handler = HttpHandler;
    type Stream = ReplyStream;

    fn serves_artifacts(publication: &Self::Publication) -> bool {
        publication.serves_artifacts()
    }

    fn authorize(
        name: &str,
        clients: Option<&Clients>,
        headers: &mut HeaderMap,
    ) -> Option<HttpHandler> {
        HttpHandler::authorize(name, clients, headers)
    }

    async fn call_route(
        &self,
        server: &HttpServer,
        handler: Option<HttpHandler>,
        request: HttpRequest,
    ) -> Reply {
        if let Some(handler) = handler {
            let module = server
                .module
                .as_ref()
                .expect("resolved HTTP module")
                .clone();
            self.call_handler(module, handler, request).await
        } else {
            self.call_publication(server.id.clone(), request).await
        }
    }

    async fn next_frame(stream: &mut ReplyStream) -> Option<Vec<u8>> {
        stream.recv().await
    }
}

struct Cancel(Option<watch::Sender<bool>>);
impl Drop for Cancel {
    fn drop(&mut self) {
        if let Some(stop) = &self.0 {
            stop.send_replace(true);
        }
    }
}

impl Dispatcher {
    pub(crate) fn new(capacity: usize) -> (Self, mpsc::Receiver<Invocation>) {
        let (tx, rx) = mpsc::channel(capacity);
        (Self(tx), rx)
    }

    pub async fn call(&self, module: Arc<Module>, handler: String, request: HttpRequest) -> Reply {
        self.call_handler(
            module,
            HttpHandler {
                name: handler,
                access: None,
            },
            request,
        )
        .await
    }

    pub async fn call_handler(
        &self,
        module: Arc<Module>,
        handler: HttpHandler,
        request: HttpRequest,
    ) -> Reply {
        self.dispatch(Target::Module(module, handler), request)
            .await
    }

    pub async fn call_publication(&self, server: String, request: HttpRequest) -> Reply {
        self.dispatch(Target::Publication(server), request).await
    }

    async fn dispatch(&self, target: Target, request: HttpRequest) -> Reply {
        let (stop, _) = watch::channel(false);
        let mut cancel = Cancel(Some(stop.clone()));
        let (reply, result) = oneshot::channel();
        self.0
            .try_send(Invocation {
                target,
                request,
                stop,
                reply,
            })
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        let response = result.await.unwrap_or(Err(StatusCode::SERVICE_UNAVAILABLE));
        if response
            .as_ref()
            .is_ok_and(|r| r.status() == StatusCode::SWITCHING_PROTOCOLS)
        {
            cancel.0.take();
        }
        response
    }
}

impl Runtime {
    async fn http_executor(
        &self,
        module: &Module,
        stop: watch::Receiver<bool>,
        resources: Resources,
    ) -> Result<Executor> {
        Executor::for_module(
            &self.config.module_dir,
            module,
            &module.js,
            &toml::Table::new(),
            stop,
            ChannelAccess {
                id: InstanceId::next(),
                channels: self.published_channels.clone(),
            },
            resources,
        )
        .await
    }

    pub(crate) async fn validate_http(
        &self,
        resources: &Resources,
        stop: &watch::Receiver<bool>,
    ) -> Result<()> {
        for server in &self.config.http_servers {
            if server
                .routes
                .values()
                .all(|group| group.endpoints.is_empty() && group.websocket.is_none())
            {
                continue;
            }
            let module = server.module.as_ref().expect("resolved route module");
            async {
                self.http_executor(module, stop.clone(), resources.clone())
                    .await?
                    .validate(server)
                    .await
            }
            .await
            .map_err(|source| {
                crate::Error::HttpModule(
                    format!("http-server '{}' module '{}'", server.id, module.name),
                    Box::new(source),
                )
            })?;
        }
        Ok(())
    }

    async fn serve_publication(
        &self,
        server: &str,
        request: HttpRequest,
        resources: &Resources,
        stop: &watch::Sender<bool>,
        stream: &mut Option<crate::agents::a2a::Subscription>,
    ) -> Reply {
        let route = self
            .config
            .http_servers
            .iter()
            .find(|s| s.id == server)
            .and_then(|s| s.routes.get(request.uri.path()))
            .ok_or(StatusCode::NOT_FOUND)?;
        let download = request.method == Method::GET
            && matches!(&route.a2a, Some(A2aRoute::Rpc(rpc)) if rpc.serves_artifacts());
        if request.method != Method::POST && !download {
            return Err(StatusCode::METHOD_NOT_ALLOWED);
        }
        let clients = match (&route.a2a, &route.mcp) {
            (Some(A2aRoute::Rpc(rpc)), _) => &rpc.clients,
            (_, Some(mcp)) => {
                if request.headers.contains_key(header::ORIGIN) {
                    return Err(StatusCode::FORBIDDEN);
                }
                &mcp.clients
            }
            _ => return Err(StatusCode::NOT_FOUND),
        };
        let Some(caller) = clients.authenticate(&request.headers) else {
            return Ok(Response::builder()
                .status(StatusCode::UNAUTHORIZED)
                .header(header::WWW_AUTHENTICATE, "Bearer")
                .body(ReplyBody::Bytes(vec![]))
                .unwrap());
        };
        if !download
            && !request
                .headers
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|s| {
                    s.split(';')
                        .next()
                        .unwrap()
                        .trim()
                        .eq_ignore_ascii_case("application/json")
                })
        {
            return Err(StatusCode::UNSUPPORTED_MEDIA_TYPE);
        }
        if let Some(mcp) = &route.mcp {
            let mut closed = stop.subscribe();
            tokio::select! {
                _ = closed.wait_for(|v| *v) => Err(StatusCode::SERVICE_UNAVAILABLE),
                result = self.serve_mcp(mcp, caller, request, resources, stop) => result,
            }
        } else if let Some(A2aRoute::Rpc(rpc)) = &route.a2a {
            resources
                .agents
                .serve_a2a(rpc, caller, request, stream, stop.subscribe())
                .await
        } else {
            Err(StatusCode::NOT_FOUND)
        }
    }

    pub(crate) async fn handle_http(
        &self,
        invocation: Invocation,
        resources: &Resources,
        mut shutdown: watch::Receiver<bool>,
    ) {
        let Invocation {
            target,
            mut request,
            stop,
            reply,
        } = invocation;
        if reply.is_closed() || *stop.borrow() || *shutdown.borrow() {
            return;
        }
        let (
            module,
            HttpHandler {
                name: handler,
                access,
            },
        ) = match target {
            Target::Module(module, handler) => (module, handler),
            Target::Publication(server) => {
                let mut stream = None;
                let result = tokio::select! {
                    // A2A admission may already be committing when the client disconnects.
                    // Each publication interrupts its own wait outside the write.
                    _=shutdown.changed()=>return,
                    result=self.serve_publication(&server,request,resources,&stop, &mut stream)=>result,
                };
                if reply.send(result).is_ok()
                    && let Some(stream) = stream
                {
                    tokio::select! {
                        _=shutdown.changed()=>{},
                        ()=stream.run()=>{},
                    }
                }
                return;
            }
        };
        let mut resources = resources.clone();
        if let Some(access) = access {
            resources.execution.access = access;
        }
        let reply = Rc::new(RefCell::new(Some(reply)));
        let pending = request
            .upgrade
            .take()
            .map(|upgrade| bindings::websocket::Pending {
                upgrade,
                stop: stop.clone(),
                reply: reply.clone(),
            });
        let result = async {
            self.http_executor(&module, stop.subscribe(), resources)
                .await?
                .handle(handler.clone(), request, pending, shutdown)
                .await
        }
        .await;
        let reply_value = match result {
            Ok(Some(response)) => Ok(response),
            Ok(None) => return,
            Err(crate::Error::BadInput) => Err(StatusCode::BAD_REQUEST),
            Err(error) => {
                tracing::error!(module=%module.name, %handler, %error, "HTTP handler failed");
                Err(StatusCode::INTERNAL_SERVER_ERROR)
            }
        };
        if let Some(reply) = reply.borrow_mut().take() {
            let _ = reply.send(reply_value);
        }
    }
}

use crate::access::Access;
pub type HttpServer = http::application::HttpServer<Dispatcher>;
pub type PathRoutes = http::application::PathRoutes<Dispatcher>;
pub type Endpoint = http::application::Endpoint<Clients>;
pub type WebSocket = http::application::WebSocket<Clients>;
use subtle::ConstantTimeEq;
pub type A2aRoute = http::application::A2aRoute<Publication>;
pub type Publication = ::agent::registry::a2a::Publication<Clients>;
pub struct McpRoute {
    pub tools: Arc<std::collections::BTreeSet<String>>,
    pub clients: Clients,
}

pub struct Clients(Vec<(String, Access)>);
impl Clients {
    pub fn new(clients: Vec<(String, Access)>) -> Self {
        Self(clients)
    }
    pub(crate) fn authenticate(&self, headers: &HeaderMap) -> Option<&Access> {
        let mut values = headers.get_all("authorization").iter();
        let (scheme, token) = values.next()?.to_str().ok()?.split_once(' ')?;
        if values.next().is_some() || !scheme.eq_ignore_ascii_case("bearer") {
            return None;
        }
        self.0.iter().find_map(|(secret, access)| {
            bool::from(secret.as_bytes().ct_eq(token.as_bytes())).then_some(access)
        })
    }
}
