use super::message::{own, record};
use crate::{
    Field, Message,
    bindings::{
        channel::{closed_error, generation_target},
        codec,
    },
    instance::InstanceId,
};
use boa_engine::{
    Context, JsNativeError, JsObject, JsResult, JsValue, js_string, object::builtins::JsPromise,
    property::PropertyKey,
};
use channel::{Buffer, Channel, Operation};
use inference::llm::ChatError;
use serde_json::{Value, json};
use std::{cell::RefCell, sync::Arc};

pub(super) struct Output {
    name: String,
    request: String,
    owner: InstanceId,
    queue: Arc<Channel<InstanceId, Message>>,
    callback: Option<JsObject>,
    external: bool,
}

pub(super) fn options(
    value: &JsValue,
    stream: bool,
    ctx: &mut Context,
) -> JsResult<(Value, Option<Output>)> {
    let mut options = json!({});
    let mut callback = None;
    let mut target = None;
    let mut request = None;
    if !value.is_undefined() {
        let object = record(value, ctx)?;
        for key in object.own_property_keys(ctx)? {
            let PropertyKey::String(name) = &key else {
                return Err(JsNativeError::typ()
                    .with_message("expected chat option name")
                    .into());
            };
            let name = name
                .to_std_string()
                .map_err(|_| JsNativeError::typ().with_message("invalid option name"))?;
            let item = own(&object, key)?;
            match name.as_str() {
                "channel" => target = Some(generation_target(&item, ctx)?),
                "onText" => {
                    callback = Some(item.as_callable().ok_or_else(|| {
                        JsNativeError::typ().with_message("expected onText function")
                    })?)
                }
                "requestId" => {
                    request = Some(
                        item.as_string()
                            .and_then(|s| s.to_std_string().ok())
                            .filter(|s| !s.trim().is_empty())
                            .ok_or_else(|| {
                                JsNativeError::typ().with_message("expected nonempty requestId")
                            })?,
                    )
                }
                _ => options[name] = codec::tree(&item, ctx)?,
            }
        }
    }
    if callback.is_some() && target.is_some() {
        return Err(JsNativeError::typ()
            .with_message("channel and onText are mutually exclusive")
            .into());
    }
    if !stream && callback.is_none() && target.is_none() {
        return Ok((options, None));
    }
    let id = InstanceId::next();
    let internal = format!("generation-{}", id.0);
    let request = request.unwrap_or_else(|| internal.clone());
    let external = target.is_some();
    let (name, owner, queue) = match target {
        Some((name, owner, sender)) => (name, owner, sender.channel),
        None => (internal, id, Arc::new(Channel::new(Buffer::Block(1)))),
    };
    Ok((
        options,
        Some(Output {
            name,
            owner,
            queue,
            request,
            callback,
            external,
        }),
    ))
}

impl Output {
    async fn send(&self, mut event: Value) -> Result<(), ChatError> {
        event["requestId"] = json!(self.request);
        let field = Field::Bytes(Arc::new(event.to_string().into_bytes()));
        let message = Arc::new([("event".encode_utf16().collect(), field)].into());
        let closed = ChatError::Failure("CHANNEL_CLOSED");
        match self.queue.send(self.owner, message) {
            Operation::Ready(()) => Ok(()),
            Operation::Pending(wait) => wait.await.map_err(|_| closed),
            Operation::Closed => Err(closed),
        }
    }

    async fn consume(&self, ctx: &RefCell<&mut Context>) -> JsResult<()> {
        let key = "event".encode_utf16().collect::<Vec<_>>();
        loop {
            let message = match self.queue.recv(self.owner) {
                Operation::Ready(message) => message,
                Operation::Pending(wait) => match wait.await {
                    Ok(v) => v,
                    Err(_) => return Ok(()),
                },
                Operation::Closed => return Ok(()),
            };
            if let Some(callback) = &self.callback {
                let Field::Bytes(bytes) = &message[&key] else {
                    unreachable!()
                };
                let event: Value = serde_json::from_slice(bytes).expect("internal event");
                let Some(text) = event["text"].as_str() else {
                    continue;
                };
                let future = {
                    let ctx = &mut ctx.borrow_mut();
                    let value =
                        callback.call(&JsValue::undefined(), &[js_string!(text).into()], ctx)?;
                    JsPromise::resolve(value, ctx)?.into_js_future(ctx)?
                };
                future.await?;
            }
        }
    }

    pub async fn run(
        &self,
        model: &inference::llm::Model,
        client: &http::NamedClient,
        messages: Vec<inference::llm::Message>,
        options: Value,
        stream: bool,
        ctx: &RefCell<&mut Context>,
    ) -> JsResult<Result<Value, ChatError>> {
        let produce = async {
            let result = model
                .generate(client, messages, options, stream, async |text| {
                    self.send(json!({"type":"delta","text":text})).await
                })
                .await;
            match &result {
                Ok(value) => {
                    let mut event = value.clone();
                    event["type"] = "done".into();
                    self.send(event).await?;
                }
                Err(ChatError::Failure(code)) => {
                    self.send(json!({"type":"error","code":code,"message":code}))
                        .await?;
                }
                Err(ChatError::Input(_)) => {}
            }
            result
        };
        if self.external {
            let closed =
                || closed_error(&self.name, "message", "send", None, &mut ctx.borrow_mut());
            tokio::select! {
                biased;
                () = self.queue.closed() => Err(closed()),
                result = produce => match result {
                    Err(ChatError::Failure("CHANNEL_CLOSED")) => Err(closed()),
                    result => Ok(result),
                }
            }
        } else {
            let producer = async {
                let result = produce.await;
                self.queue.close().expect("private channel");
                Ok(result)
            };
            let (result, ()) = tokio::try_join!(producer, self.consume(ctx))?;
            Ok(result)
        }
    }
}
