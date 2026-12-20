use crate::{
    Runtime,
    bindings::{self, ChannelAccess, Resources},
    executor::Executor,
    instance::InstanceId,
    module::Module,
};
use anyhow::{Context, Result};
use spore_http::http::{HeaderMap, Method, Response, StatusCode, Uri};
use std::{cell::RefCell, rc::Rc, sync::Arc};
use tokio::sync::{mpsc, oneshot, watch};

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
    File(Arc<volume::Volume>, String),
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

pub(crate) struct Invocation {
    module: Arc<Module>,
    handler: String,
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
        let (stop, _) = watch::channel(false);
        let mut cancel = Cancel(Some(stop.clone()));
        let (reply, result) = oneshot::channel();
        self.0
            .try_send(Invocation {
                module,
                handler,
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
    fn http_executor(
        &self,
        module: &Module,
        stop: watch::Receiver<bool>,
        resources: &Resources,
    ) -> Result<Executor> {
        Executor::for_module(
            &self.config.module_dir,
            module,
            &toml::Table::new(),
            stop,
            ChannelAccess {
                id: InstanceId::next(),
                channels: self.published_channels.clone(),
            },
            resources.clone(),
        )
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
                self.http_executor(module, stop.clone(), resources)?
                    .validate(server)
                    .await
            }
            .await
            .with_context(|| format!("http-server '{}' module '{}'", server.id, module.name))?;
        }
        Ok(())
    }

    pub(crate) async fn handle_http(
        &self,
        invocation: Invocation,
        resources: &Resources,
        shutdown: watch::Receiver<bool>,
    ) {
        let Invocation {
            module,
            handler,
            mut request,
            stop,
            reply,
        } = invocation;
        if reply.is_closed() || *stop.borrow() || *shutdown.borrow() {
            return;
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
            self.http_executor(&module, stop.subscribe(), resources)?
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
