use super::tensor;
use crate::{
    metrics::{MetricCatalog, entities::ModelMetrics},
    models::ModelRegistry,
};
use boa_engine::{
    Context, JsArgs, JsData, JsNativeError, JsObject, JsResult, JsValue, NativeFunction,
    class::{Class, ClassBuilder},
    js_string,
    property::Attribute,
};
use boa_gc::{Finalize, Trace};
use std::{
    cell::RefCell,
    sync::{Arc, Weak},
};
use tokio::{sync::Mutex, task::JoinSet};

#[derive(Trace, Finalize, JsData)]
pub(super) struct Model {
    id: String,
    #[unsafe_ignore_trace] // The registry owns the session independently of JS garbage collection.
    session: Weak<Mutex<inference::Model>>,
    #[unsafe_ignore_trace]
    metrics: Option<Arc<ModelMetrics>>,
}

fn get(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = args
        .get_or_undefined(0)
        .as_string()
        .ok_or_else(|| JsNativeError::typ().with_message("expected a model ID string"))?
        .to_std_string()
        .map_err(|_| JsNativeError::reference().with_message("unknown model ID"))?;
    let session = ctx
        .get_data::<ModelRegistry>()
        .expect("registered model registry")
        .get(&id)
        .map(Arc::downgrade)
        .ok_or_else(|| JsNativeError::reference().with_message(format!("unknown model '{id}'")))?;
    let metrics = ctx
        .get_data::<Arc<MetricCatalog>>()
        .and_then(|c| c.models.get(&id))
        .cloned();
    Ok(Model::from_data(
        Model {
            id,
            session,
            metrics,
        },
        ctx,
    )?
    .into())
}

async fn run(this: &JsValue, args: &[JsValue], ctx: &RefCell<&mut Context>) -> JsResult<JsValue> {
    let (id, session, metrics) = this
        .as_object()
        .and_then(|object| {
            object.downcast_ref::<Model>().map(|model| {
                (
                    model.id.clone(),
                    model.session.upgrade(),
                    model.metrics.clone(),
                )
            })
        })
        .ok_or_else(|| JsNativeError::typ().with_message("expected Model"))?;
    let session = session.ok_or_else(|| {
        JsNativeError::reference().with_message(format!("model '{id}' has been released"))
    })?;
    let input = tensor::native(args.get_or_undefined(0))?;
    let queue = metrics.as_ref().and_then(|m| m.queue.as_ref());
    let start = queue.map(|_| std::time::Instant::now());
    let mut session = session.lock_owned().await;
    if let (Some(queue), Some(start)) = (queue, start) {
        queue.observe(start.elapsed().as_secs_f64());
    }
    // Dropping the job cancels queued work. A running worker owns its input and session guard.
    let mut worker = JoinSet::new();
    worker.spawn_blocking(move || match metrics {
        Some(metrics) => metrics.run(|| session.run(&input)),
        None => session.run(&input),
    });
    let outputs = worker
        .join_next()
        .await
        .expect("one inference worker")
        .map_err(|e| JsNativeError::error().with_message(format!("model '{id}' worker: {e}")))?
        .map_err(|e| JsNativeError::error().with_message(format!("run model '{id}': {e:#}")))?;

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
            .method(js_string!("run"), 1, NativeFunction::from_async_fn(run));
        Ok(())
    }

    fn data_constructor(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<Self> {
        Err(JsNativeError::typ()
            .with_message("use Model.get(id)")
            .into())
    }
}
