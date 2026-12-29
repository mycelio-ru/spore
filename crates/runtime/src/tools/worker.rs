//! A launch owns its tool calls. The runtime keeps hooks and live endpoints local.
use super::{Calls, Instances, Registry, Route, Selection, SporeError, Target};
use futures_util::{StreamExt, stream::FuturesUnordered};
use serde_json::Value;
use std::{collections::BTreeSet, sync::Arc};
use tokio::sync::{mpsc, oneshot};

#[derive(Clone)]
pub(crate) struct Client {
    pub registry: Arc<Registry>,
    pub allowed: Arc<BTreeSet<String>>,
    instances: Instances,
    sender: mpsc::Sender<Request>,
}

struct Request {
    id: String,
    args: Option<Value>,
    route: Route,
    reply: oneshot::Sender<Result<Value, SporeError>>,
}

impl Client {
    pub fn new(calls: Calls) -> (Self, impl Future<Output = ()>) {
        let (Selection::Instance(allowed), Route::Registry(instances)) =
            (&calls.allowed, &calls.route)
        else {
            unreachable!("only instances use the worker tool client")
        };
        let (sender, inbox) = mpsc::channel(64);
        let client = Self {
            registry: calls.registry.clone(),
            allowed: allowed.clone(),
            instances: instances.clone(),
            sender,
        };
        (client, serve(calls, inbox))
    }

    pub fn request(
        &self,
        id: String,
        args: Option<Value>,
    ) -> impl Future<Output = Result<Value, SporeError>> + use<> {
        // Pin even an unavailable endpoint before the worker can yield or the owner can restart.
        let tool = &self.registry[&id];
        let endpoint = match &tool.target {
            Target::Instance(group) => self.instances.get(group),
            _ => None,
        };
        let route = Route::Bound {
            endpoint,
            deadline: tokio::time::Instant::now() + tool.timeout,
        };
        let sender = self.sender.clone();
        async move {
            let (reply, result) = oneshot::channel();
            let cancelled =
                || SporeError::new("ToolError", "TOOL_CANCELLED", "tool", "Tool call ended");
            sender
                .send(Request {
                    id,
                    args,
                    route,
                    reply,
                })
                .await
                .map_err(|_| cancelled())?;
            result.await.map_err(|_| cancelled())?
        }
    }
}

async fn serve(calls: Calls, mut inbox: mpsc::Receiver<Request>) {
    let mut pending = FuturesUnordered::new();
    loop {
        tokio::select! {
            Some(request) = inbox.recv() => pending.push(request.handle(calls.clone())),
            Some(()) = pending.next(), if !pending.is_empty() => {}
            else => return,
        }
    }
}

impl Request {
    async fn handle(self, mut calls: Calls) {
        let Self {
            id,
            args,
            route,
            mut reply,
        } = self;
        let work = async {
            if let Some(args) = args {
                calls.route = route;
                let output = calls.call(&id, args, None).await?;
                tracing::debug!(tool=%id,call_id=%output.call_id,"Tool completed");
                Ok(output.value)
            } else {
                if !calls.allowed.contains(&id)
                    || !calls
                        .resources
                        .execution
                        .access
                        .enforce("tool", &id, "view")
                {
                    return Err(crate::access::denied());
                }
                calls.definition(&id).await.cloned()
            }
        };
        tokio::select! {
            biased;
            () = reply.closed() => {}
            result = work => { let _ = reply.send(result); }
        }
    }
}
