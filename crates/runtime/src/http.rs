use crate::{
    Runtime,
    bindings::{self, ChannelAccess, Resources},
    config::http::{A2aRoute, Clients},
    executor::Executor,
    instance::InstanceId,
    module::Module,
};
use anyhow::{Context, Result};
use spore_http::http::{HeaderMap, Method, Response, StatusCode, Uri, header};
use std::{cell::RefCell, rc::Rc, sync::Arc};
use tokio::sync::{mpsc, oneshot, watch};
use url::Url;

pub(crate) fn service_url(raw: &str) -> Option<Url> {
    let url = spore_http::absolute_http_url(raw).ok()?;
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

pub struct HttpRequest {
    pub method: Method,
    pub uri: Uri,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
    pub upgrade: Option<spore_http::websocket::Upgrade>,
    pub params: Vec<(String, String)>,
}

pub enum ReplyBody {
    Bytes(Vec<u8>),
    Stream(ReplyStream),
    File(Arc<volume::Volume>, String),
}

pub struct ReplyStream {
    pub(crate) rx: mpsc::Receiver<Vec<u8>>,
    pub(crate) caller: crate::access::Access,
    pub(crate) agent: String,
}

impl ReplyStream {
    pub async fn recv(&mut self) -> Option<Vec<u8>> {
        let frame = self.rx.recv().await?;
        // A frame may have been queued before the producer observed revocation.
        self.caller
            .permitted("agent", &self.agent, "view")
            .then_some(frame)
    }
}

#[derive(Debug)]
pub(crate) struct BadInput;
impl std::fmt::Display for BadInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("invalid request body")
    }
}
impl std::error::Error for BadInput {}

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
            .with_context(|| format!("http-server '{}' module '{}'", server.id, module.name))?;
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
            Err(e) if e.is::<BadInput>() => Err(StatusCode::BAD_REQUEST),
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
