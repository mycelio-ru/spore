mod message;
pub(super) use message::{reply, user_message};
mod stream;
use super::tensor;
use crate::{
    metrics::MetricCatalog,
    models::{LoadedModel, ModelRegistry},
};
use boa_engine::{
    Context, JsArgs, JsData, JsNativeError, JsObject, JsResult, JsValue, NativeFunction,
    class::{Class, ClassBuilder},
    js_string,
    object::builtins::JsPromise,
    property::Attribute,
};
use boa_gc::{Finalize, Trace};
use std::{
    cell::RefCell,
    sync::{Arc, Weak},
};
use tokio::task::JoinSet;

#[derive(Trace, Finalize, JsData)]
pub(super) struct Model {
    id: String,
    #[unsafe_ignore_trace] // The registry owns the session independently of JS garbage collection.
    session: Weak<LoadedModel>,
    stream: Option<bool>,
}

fn get(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = args
        .get_or_undefined(0)
        .as_string()
        .ok_or_else(|| JsNativeError::typ().with_message("expected a model ID string"))?
        .to_std_string()
        .map_err(|_| JsNativeError::reference().with_message("unknown model ID"))?;
    if !super::access::visible(ctx, "model", &id) {
        return Err(JsNativeError::reference()
            .with_message(format!("unknown model '{id}'"))
            .into());
    }
    let session = ctx
        .get_data::<ModelRegistry>()
        .expect("registered model registry")
        .get(&id)
        .map(Arc::downgrade)
        .ok_or_else(|| JsNativeError::reference().with_message(format!("unknown model '{id}'")))?;
    let stream = match args.get(1).filter(|v| !v.is_undefined()) {
        None => None,
        Some(value) => {
            let options = super::codec::tree(value, ctx)?;
            if !options
                .as_object()
                .is_some_and(|o| o.keys().all(|k| k == "stream"))
            {
                return Err(JsNativeError::typ()
                    .with_message("expected model options")
                    .into());
            }
            options
                .get("stream")
                .map(|v| {
                    v.as_bool()
                        .ok_or_else(|| JsNativeError::typ().with_message("expected boolean stream"))
                })
                .transpose()?
        }
    };
    Ok(Model::from_data(
        Model {
            id,
            session,
            stream,
        },
        ctx,
    )?
    .into())
}

fn resolve(
    this: &JsValue,
    ctx: &mut Context,
) -> JsResult<(String, Arc<LoadedModel>, Option<bool>)> {
    let (id, session, stream) = this
        .as_object()
        .and_then(|object| {
            object
                .downcast_ref::<Model>()
                .map(|model| (model.id.clone(), model.session.upgrade(), model.stream))
        })
        .ok_or_else(|| JsNativeError::typ().with_message("expected Model"))?;
    super::access::enforce(ctx, "model", &id, "run")?;
    let session = session.ok_or_else(|| {
        JsNativeError::reference().with_message(format!("model '{id}' has been released"))
    })?;
    Ok((id, session, stream))
}

fn chat(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsPromise> {
    let (id, session, stream) = resolve(this, ctx)?;
    let LoadedModel::Chat { model, client } = session.as_ref() else {
        return Err(JsNativeError::typ()
            .with_message("model.chat requires openai-chat")
            .into());
    };
    let messages = message::messages(args.get_or_undefined(0), ctx)?;
    let stream = stream.unwrap_or(model.stream);
    let (options, output) = stream::options(args.get_or_undefined(1), stream, ctx)?;
    let (model, client) = (model.clone(), client.clone());
    Ok(JsPromise::from_async_fn(
        async move |ctx| {
            // Encoding images may have suspended the caller since resolve().
            if messages
                .iter()
                .any(|m| matches!(m, inference::llm::Message::UserParts(_)))
            {
                super::access::enforce(&mut ctx.borrow_mut(), "model", &id, "run")?;
            }
            let result = if let Some(output) = output {
                output
                    .run(&model, &client, messages, options, stream, ctx)
                    .await?
            } else {
                model
                    .generate(&client, messages, options, false, async |_| Ok(()))
                    .await
            };
            match result {
                Ok(value) => JsValue::from_json(&value, &mut ctx.borrow_mut()),
                Err(inference::llm::ChatError::Input(message)) => {
                    Err(JsNativeError::typ().with_message(message).into())
                }
                Err(inference::llm::ChatError::Failure(code)) => {
                    let mut error = crate::errors::SporeError::new(
                        "ModelError",
                        code,
                        "model",
                        format!("model '{id}': {code}"),
                    );
                    error.details = serde_json::json!({"modelId":id});
                    Err(error.into_js(&mut ctx.borrow_mut()))
                }
            }
        },
        ctx,
    ))
}

async fn run(this: &JsValue, args: &[JsValue], ctx: &RefCell<&mut Context>) -> JsResult<JsValue> {
    let (id, session, _) = resolve(this, &mut ctx.borrow_mut())?;
    let LoadedModel::Onnx(session) = session.as_ref() else {
        return Err(JsNativeError::typ()
            .with_message("model.run requires onnxruntime")
            .into());
    };
    let input = tensor::native(args.get_or_undefined(0))?;
    let metrics = ctx
        .borrow()
        .get_data::<Arc<MetricCatalog>>()
        .and_then(|c| c.models.get(&id))
        .cloned();
    let queue = metrics.as_ref().and_then(|m| m.queue.as_ref());
    let start = queue.map(|_| std::time::Instant::now());
    let mut session = session.clone().lock_owned().await;
    if let (Some(queue), Some(start)) = (queue, start) {
        queue.observe(start.elapsed().as_secs_f64());
    }
    // Dropping the job cancels queued work. A running worker owns its input and session guard.
    let mut worker = JoinSet::new();
    worker.spawn_blocking(move || match metrics {
        Some(metrics) => metrics.run(|| session.run(&input)),
        None => session.run(&input),
    });
    let failure = |code, message| {
        let mut error = crate::errors::SporeError::new("ModelError", code, "model", message);
        error.details = serde_json::json!({"modelId": id});
        error.into_js(&mut ctx.borrow_mut())
    };
    let outputs = worker
        .join_next()
        .await
        .expect("one inference worker")
        .map_err(|e| failure("MODEL_WORKER_FAILED", format!("model '{id}' worker: {e}")))?
        .map_err(|e| failure("MODEL_RUN_FAILED", format!("run model '{id}': {e:#}")))?;

    let mut ctx = ctx.borrow_mut();
    let result = JsObject::with_null_proto();
    for (name, output) in outputs {
        let value = tensor::wrap(Ok(output), &mut ctx)?;
        result.create_data_property_or_throw(js_string!(name.as_str()), value, &mut ctx)?;
    }
    Ok(result.into())
}

impl Class for Model {
    const NAME: &'static str = "Model";
    const ATTRIBUTES: Attribute = Attribute::empty();

    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        class
            .static_method(js_string!("get"), 1, NativeFunction::from_fn_ptr(get))
            .method(
                js_string!("chat"),
                1,
                NativeFunction::from_fn_ptr(|this, args, ctx| {
                    Ok(chat(this, args, ctx)
                        .or_else(|e| JsPromise::reject(e, ctx))?
                        .into())
                }),
            )
            .method(js_string!("run"), 1, NativeFunction::from_async_fn(run));
        Ok(())
    }

    fn data_constructor(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<Self> {
        Err(JsNativeError::typ()
            .with_message("use Model.get(id)")
            .into())
    }
}
