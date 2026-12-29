use crate::{
    signal_graph::{Action, Signals},
    signal_processor::{SignalProcessor, Value},
};
use boa_engine::{
    Context, JsArgs, JsBigInt, JsNativeError, JsResult, JsValue, NativeFunction, js_string,
    object::{ObjectInitializer, builtins::JsPromise},
    property::Attribute,
};
use signal_processor_abi::*;
use std::{cell::RefCell, collections::BTreeMap, ffi::CString, sync::Arc};
use tokio::sync::watch;

#[derive(Default)]
struct PttOwners(RefCell<BTreeMap<String, watch::Sender<()>>>);

pub(crate) fn release_ptt(ctx: &mut Context) {
    ctx.remove_data::<PttOwners>();
}

fn ptt(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let device = id(this)?;
    let graph = args.get_or_undefined(0);
    if graph.is_null() {
        if let Some(owners) = ctx.get_data::<PttOwners>()
            && let Some(owner) = owners.0.borrow().get(&device)
        {
            // Cut writes even if the controller is busy starting another graph.
            owner.send_replace(());
        }
        return operation(this, ctx, Action::ReleasePtt);
    }
    let graph = text(graph)?;
    let hz = args
        .get_or_undefined(1)
        .as_number()
        .ok_or_else(|| JsNativeError::typ().with_message("expected TX frequency in Hz"))?;
    if ctx.get_data::<PttOwners>().is_none() {
        ctx.insert_data(PttOwners::default());
    }
    let owner = ctx
        .get_data::<PttOwners>()
        .unwrap()
        .0
        .borrow_mut()
        .entry(device)
        .or_insert_with(|| watch::Sender::new(()))
        .subscribe();
    operation(this, ctx, Action::Ptt { graph, hz, owner })
}

pub(super) fn text(value: &JsValue) -> JsResult<String> {
    value
        .as_string()
        .and_then(|s| s.to_std_string().ok())
        .ok_or_else(|| {
            JsNativeError::typ()
                .with_message("expected a string")
                .into()
        })
}
pub(super) fn error(e: impl std::fmt::Display) -> boa_engine::JsError {
    JsNativeError::error().with_message(format!("{e:#}")).into()
}
fn service(ctx: &Context) -> &Signals {
    ctx.get_data::<Arc<Signals>>().expect("registered signals")
}
fn id(this: &JsValue) -> JsResult<String> {
    this.as_object()
        .and_then(|o| o.downcast_ref::<String>().map(|s| s.clone()))
        .ok_or_else(|| {
            JsNativeError::typ()
                .with_message("expected a signal handle")
                .into()
        })
}
fn device(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let name = text(args.get_or_undefined(0))?;
    if !service(ctx).has_device(&name) {
        return Err(JsNativeError::reference()
            .with_message(format!("unknown signal-device '{name}'"))
            .into());
    }
    Ok(ObjectInitializer::with_native_data(name, ctx)
        .function(NativeFunction::from_fn_ptr(ptt), js_string!("ptt"), 2)
        .function(
            NativeFunction::from_fn_ptr(|this, args, ctx| {
                let hz = args.get_or_undefined(0).as_number().ok_or_else(|| {
                    JsNativeError::typ().with_message("expected center frequency in Hz")
                })?;
                operation(this, ctx, Action::Tune(hz))
            }),
            js_string!("setCenterFrequency"),
            1,
        )
        .build()
        .into())
}

fn graph(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = text(args.get_or_undefined(0))?;
    if !service(ctx).has_graph(&id) {
        return Err(JsNativeError::reference()
            .with_message(format!("unknown signal-graph '{id}'"))
            .into());
    }
    Ok(ObjectInitializer::with_native_data(id, ctx)
        .function(
            NativeFunction::from_fn_ptr(|t, _, c| operation(t, c, Action::Start)),
            js_string!("start"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(|t, _, c| operation(t, c, Action::Stop)),
            js_string!("stop"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(|t, _, c| operation(t, c, Action::Wait)),
            js_string!("wait"),
            0,
        )
        .build()
        .into())
}
fn operation(this: &JsValue, ctx: &mut Context, action: Action) -> JsResult<JsValue> {
    let call = service(ctx).command(&id(this)?, action);
    Ok(JsPromise::from_async_fn(
        async move |_| {
            Ok(call
                .await
                .map_err(error)?
                .map_or_else(JsValue::undefined, |s| js_string!(s).into()))
        },
        ctx,
    )
    .into())
}
fn processor(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = text(args.get_or_undefined(0))?;
    if service(ctx).processor(&id).is_none() {
        return Err(JsNativeError::reference()
            .with_message(format!("unknown signal-processor '{id}'"))
            .into());
    }
    Ok(ObjectInitializer::with_native_data(id, ctx)
        .function(NativeFunction::from_fn_ptr(get), js_string!("get"), 1)
        .function(NativeFunction::from_fn_ptr(set), js_string!("set"), 2)
        .build()
        .into())
}
fn handle<'a>(ctx: &'a Context, this: &JsValue) -> JsResult<&'a SignalProcessor> {
    service(ctx).processor(&id(this)?).ok_or_else(|| {
        JsNativeError::typ()
            .with_message("expected a SignalProcessor")
            .into()
    })
}
fn get(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let call = handle(ctx, this)?.read(text(args.get_or_undefined(0))?);
    Ok(JsPromise::from_async_fn(
        async move |_| {
            Ok(match call.await.map_err(error)? {
                Value::Bool(v) => v.into(),
                Value::Integer(v) => JsBigInt::from(v).into(),
                Value::Real(v) => v.into(),
                Value::String(s) => js_string!(s.to_str().expect("validated UTF-8")).into(),
            })
        },
        ctx,
    )
    .into())
}
fn scalar(v: &JsValue, tag: u32) -> Option<Value> {
    match tag {
        SPORE_BOOL => v.as_boolean().map(Value::Bool),
        SPORE_I64 => v
            .as_bigint()
            .and_then(|b| i64::try_from(b.as_inner()).ok())
            .or_else(|| {
                v.as_number()
                    .filter(|n| n.fract() == 0. && n.abs() <= 9_007_199_254_740_991.)
                    .map(|n| n as i64)
            })
            .map(Value::Integer),
        SPORE_F64 => v.as_number().filter(|n| n.is_finite()).map(Value::Real),
        SPORE_STRING => CString::new(text(v).ok()?).ok().map(Value::String),
        _ => None,
    }
}
fn set(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let proc = handle(ctx, this)?;
    let name = text(args.get_or_undefined(0))?;
    let call = (|| {
        let spec = proc.descriptor().variables.get(&name).ok_or_else(|| {
            JsNativeError::typ().with_message(format!("unknown variable '{name}'"))
        })?;
        let value = scalar(args.get_or_undefined(1), spec.value_type).ok_or_else(|| {
            JsNativeError::typ().with_message(format!("invalid value for '{name}'"))
        })?;
        Ok::<_, JsNativeError>(proc.write(name, value))
    })();
    let call = match call {
        Ok(call) => call,
        Err(error) => return Ok(JsPromise::from_result(Err::<JsValue, _>(error), ctx)?.into()),
    };
    Ok(JsPromise::from_async_fn(
        async move |_| {
            call.await.map_err(error)?;
            Ok(JsValue::undefined())
        },
        ctx,
    )
    .into())
}
pub(super) fn register(ctx: &mut Context) -> JsResult<()> {
    for (name, getter) in [
        (
            js_string!("SignalDevice"),
            NativeFunction::from_fn_ptr(device),
        ),
        (
            js_string!("SignalGraph"),
            NativeFunction::from_fn_ptr(graph),
        ),
        (
            js_string!("SignalProcessor"),
            NativeFunction::from_fn_ptr(processor),
        ),
    ] {
        let obj = ObjectInitializer::new(ctx)
            .function(getter, js_string!("get"), 1)
            .build();
        ctx.register_global_property(name, obj, Attribute::empty())?;
    }
    Ok(())
}
