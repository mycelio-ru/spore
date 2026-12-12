use boa_engine::{
    Context, JsArgs, JsNativeError, JsResult, JsValue, NativeFunction, Source, js_string,
    object::{
        FunctionObjectBuilder,
        builtins::{JsArray, JsPromise, JsUint8Array},
    },
    property::Attribute,
};
use std::{collections::BTreeMap, rc::Rc, sync::Arc};
use volume::Volume;

pub(crate) type Volumes = Rc<BTreeMap<String, Arc<Volume>>>;

fn string(value: &JsValue) -> JsResult<String> {
    value
        .as_string()
        .ok_or_else(|| JsNativeError::typ().with_message("expected a string"))?
        .to_std_string()
        .map_err(|_| {
            JsNativeError::typ()
                .with_message("invalid Unicode string")
                .into()
        })
}

fn lookup(args: &[JsValue], ctx: &Context) -> JsResult<(String, Arc<Volume>)> {
    let id = string(args.get_or_undefined(0))?;
    let volume = ctx
        .get_data::<Volumes>()
        .expect("registered volumes")
        .get(&id)
        .cloned()
        .ok_or_else(|| JsNativeError::reference().with_message(format!("unknown volume '{id}'")))?;
    Ok((id, volume))
}

fn error(e: impl std::fmt::Display) -> JsNativeError {
    JsNativeError::error().with_message(e.to_string())
}

pub(crate) fn register(ctx: &mut Context, volumes: Volumes) -> JsResult<()> {
    ctx.insert_data(volumes);
    let check_volume = NativeFunction::from_fn_ptr(|_, args, ctx| {
        lookup(args, ctx)?;
        Ok(JsValue::undefined())
    });
    let check_path = NativeFunction::from_fn_ptr(|_, args, _| {
        Volume::validate(&string(args.get_or_undefined(0))?)
            .map_err(|e| JsNativeError::typ().with_message(e.to_string()))?;
        Ok(JsValue::undefined())
    });
    let list = NativeFunction::from_async_fn(async |_, args, ctx| {
        let (id, volume) = lookup(args, &ctx.borrow())?;
        let paths = tokio::task::spawn_blocking(move || volume.list())
            .await
            .map_err(error)?
            .map_err(|e| error(format!("list volume '{id}': {e}")))?;
        Ok(JsArray::from_iter(
            paths.into_iter().map(|p| js_string!(p).into()),
            &mut ctx.borrow_mut(),
        )
        .into())
    });
    let read = NativeFunction::from_async_fn(async |_, args, ctx| {
        let (id, volume) = lookup(args, &ctx.borrow())?;
        let path = string(args.get_or_undefined(1))?;
        let text = args.get_or_undefined(2).to_boolean();
        let description = format!("read volume '{id}', file '{path}'");
        let bytes = tokio::task::spawn_blocking(move || volume.read(&path))
            .await
            .map_err(error)?
            .map_err(|e| error(format!("{description}: {e}")))?;
        if text {
            let contents =
                String::from_utf8(bytes).map_err(|e| error(format!("{description}: {e}")))?;
            Ok(js_string!(contents).into())
        } else {
            Ok(JsUint8Array::from_iter(bytes, &mut ctx.borrow_mut())?.into())
        }
    });
    let write = NativeFunction::from_fn_ptr(|_, args, ctx| {
        let (id, volume) = lookup(args, ctx)?;
        volume
            .ensure_writable()
            .map_err(|e| error(format!("volume '{id}': {e}")))?;
        let path = string(args.get_or_undefined(1))?;
        let object = args
            .get_or_undefined(2)
            .as_object()
            .ok_or_else(|| JsNativeError::typ().with_message("expected a Uint8Array"))?;
        let bytes = JsUint8Array::from_object(object)?.to_vec(ctx)?;
        Ok(JsPromise::from_async_fn(
            async move |_| {
                let description = format!("write volume '{id}', file '{path}'");
                tokio::task::spawn_blocking(move || volume.write(&path, &bytes))
                    .await
                    .map_err(error)?
                    .map_err(|e| error(format!("{description}: {e}")))?;
                Ok(JsValue::undefined())
            },
            ctx,
        )
        .into())
    });
    let functions = [check_volume, check_path, list, read, write]
        .map(|f| FunctionObjectBuilder::new(ctx.realm(), f).build().into());
    let factory = ctx.eval(Source::from_bytes(include_str!("volume.js")))?;
    let api = factory.as_callable().expect("volume factory").call(
        &JsValue::undefined(),
        &functions,
        ctx,
    )?;
    ctx.register_global_property(js_string!("Volume"), api, Attribute::empty())
}
