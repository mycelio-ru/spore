use super::{ContextField, Registry, Target, bindings};
use crate::instance::InstanceId;
use boa_engine::{Context, JsValue, Module, js_string, object::builtins::JsPromise};
use serde_json::Value;
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
    sync::{Arc, Mutex, Weak},
};
use tokio::sync::{mpsc, oneshot};

type Reply<T> = Result<T, &'static str>;
pub(crate) type Inbox = mpsc::Receiver<Ticket>;

#[derive(Clone)]
pub(crate) struct Instances(Arc<BTreeMap<String, Mutex<Option<Endpoint>>>>);

#[derive(Clone)]
pub(super) struct Endpoint {
    id: InstanceId,
    sender: mpsc::Sender<Ticket>,
}

impl Instances {
    pub fn new(tools: &Registry) -> Self {
        Self(Arc::new(
            tools
                .values()
                .filter_map(|tool| match &tool.target {
                    Target::Instance(group) => Some((group.clone(), Mutex::default())),
                    _ => None,
                })
                .collect(),
        ))
    }

    pub(crate) fn serves(&self, group: &str) -> bool {
        self.0.contains_key(group)
    }

    pub fn listen(&self, group: &str, id: InstanceId) -> Option<Inbox> {
        let slot = self.0.get(group)?;
        let (sender, inbox) = mpsc::channel(1);
        *slot.lock().unwrap() = Some(Endpoint { id, sender });
        Some(inbox)
    }

    pub(super) fn get(&self, group: &str) -> Option<Endpoint> {
        self.0
            .get(group)?
            .lock()
            .unwrap()
            .clone()
            .filter(|e| !e.sender.is_closed())
    }
}

pub(crate) struct Ticket {
    handler: String,
    ready: oneshot::Sender<Reply<Ready>>,
}

pub(super) struct Ready(oneshot::Sender<Invocation>);

struct Invocation {
    args: Value,
    fields: BTreeSet<ContextField>,
    call: Weak<bindings::tool::Remote>,
    reply: oneshot::Sender<Reply<Value>>,
}

impl Endpoint {
    // Don't report toolStart while waiting behind another handler or a missing export.
    pub(super) async fn reserve(&self, handler: &str) -> Reply<Ready> {
        let (ready, rx) = oneshot::channel();
        tracing::debug!(instance=?self.id, handler, "Waiting for instance tool");
        self.sender
            .send(Ticket {
                handler: handler.into(),
                ready,
            })
            .await
            .map_err(|_| "TOOL_UNAVAILABLE")?;
        let ready = rx.await.map_err(|_| "TOOL_UNAVAILABLE")??;
        if ready.0.is_closed() {
            return Err("TOOL_UNAVAILABLE");
        }
        Ok(ready)
    }
}

impl Ready {
    pub(super) async fn invoke(
        self,
        args: &Value,
        fields: &BTreeSet<ContextField>,
        call: &Rc<bindings::tool::Call>,
    ) -> Reply<Value> {
        let (reply, mut result) = oneshot::channel();
        let (remote, mut requests) = bindings::tool::Remote::new(call);
        self.0
            .send(Invocation {
                args: args.clone(),
                fields: fields.clone(),
                call: Arc::downgrade(&remote),
                reply,
            })
            .map_err(|_| "TOOL_UNAVAILABLE")?;
        loop {
            tokio::select! {
                result = &mut result => return result.map_err(|_| "UNKNOWN_TOOL_RESULT")?,
                Some(request) = requests.recv() => request(call),
            }
        }
    }
}

impl Ticket {
    pub(crate) async fn execute(self, module: Module, ctx: &RefCell<&mut Context>) {
        if self.ready.is_closed() {
            return;
        }
        let Some(target) = module
            .get_value(js_string!(self.handler.as_str()), &mut ctx.borrow_mut())
            .ok()
            .and_then(|v| v.as_callable())
        else {
            let _ = self.ready.send(Err("TOOL_UNAVAILABLE"));
            return;
        };
        let (start, request) = oneshot::channel();
        if self.ready.send(Ok(Ready(start))).is_err() {
            return;
        }
        let Ok(request) = request.await else {
            return;
        };
        let result = async {
            let promise = {
                let call = request
                    .call
                    .upgrade()
                    .filter(|c| c.active())
                    .ok_or("TOOL_CANCELLED")?;
                let ctx = &mut ctx.borrow_mut();
                let mut args = vec![
                    JsValue::from_json(&request.args, ctx).map_err(|_| "TOOL_INVALID_ARGUMENTS")?,
                ];
                args.extend(
                    call.context(&request.fields, ctx)
                        .map_err(|_| "TOOL_EXECUTION_FAILED")?,
                );
                drop(call);
                let value = target
                    .call(&JsValue::undefined(), &args, ctx)
                    .map_err(|_| "TOOL_EXECUTION_FAILED")?;
                JsPromise::resolve(value, ctx)
                    .and_then(|p| p.into_js_future(ctx))
                    .map_err(|_| "TOOL_EXECUTION_FAILED")?
            };
            // A caller timeout cannot unwind JS. Keep the instance busy until settlement.
            let value = promise.await.map_err(|_| "TOOL_EXECUTION_FAILED")?;
            bindings::tree(&value, &mut ctx.borrow_mut()).map_err(|_| "TOOL_INVALID_RESULT")
        }
        .await;
        let _ = request.reply.send(result);
    }
}
