use super::access;
use crate::{Volumes, executor::fiber};
use boa_engine::{
    Context, JsArgs, JsData, JsNativeError, JsResult, JsValue, NativeFunction,
    class::{Class, ClassBuilder},
    js_string,
    object::{
        IntegrityLevel, ObjectInitializer,
        builtins::{JsArray, JsPromise, JsUint8Array},
    },
    property::Attribute,
};
use boa_gc::{Finalize, Trace};
use std::sync::Arc;
use volume::Volume;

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

pub(super) fn byte_count(value: &JsValue, name: &str) -> JsResult<Option<u64>> {
    if value.is_undefined() {
        return Ok(None);
    }
    const MAX_SAFE_INTEGER: f64 = ((1_u64 << 53) - 1) as f64;
    let number = value
        .as_number()
        .filter(|n| (0.0..=MAX_SAFE_INTEGER).contains(n) && n.fract() == 0.0)
        .ok_or_else(|| {
            JsNativeError::typ().with_message(format!("{name} must be a nonnegative safe integer"))
        })?;
    Ok(Some(number as u64))
}

fn lookup(id: &str, ctx: &Context) -> JsResult<Arc<Volume>> {
    ctx.get_data::<Volumes>()
        .expect("registered volumes")
        .get(id)
        .cloned()
        .ok_or_else(|| {
            JsNativeError::reference()
                .with_message(format!("unknown volume '{id}'"))
                .into()
        })
}

fn error(e: impl std::fmt::Display) -> JsNativeError {
    JsNativeError::error().with_message(e.to_string())
}

pub(super) fn option(args: &[JsValue], key: &str, ctx: &mut Context) -> JsResult<JsValue> {
    let options = args.get_or_undefined(0);
    if options.is_undefined() {
        return Ok(JsValue::undefined());
    }
    options.to_object(ctx)?.get(js_string!(key), ctx)
}

fn promise(result: JsResult<JsPromise>, ctx: &mut Context) -> JsResult<JsValue> {
    Ok(result.or_else(|e| JsPromise::reject(e, ctx))?.into())
}

type FilePath = (String, String);

#[derive(Trace, Finalize, JsData)]
struct FileHandle(FilePath);

pub(super) fn native_file(
    value: &JsValue,
    action: &str,
    ctx: &mut Context,
) -> JsResult<(Arc<Volume>, String)> {
    let (_, volume, path) = named_file(value, action, ctx)?;
    Ok((volume, path))
}

pub(super) fn named_file(
    value: &JsValue,
    action: &str,
    ctx: &mut Context,
) -> JsResult<(String, Arc<Volume>, String)> {
    let (id, path) = value
        .as_object()
        .and_then(|o| o.downcast_ref::<FileHandle>().map(|f| f.0.clone()))
        .ok_or_else(|| JsNativeError::typ().with_message("expected a Volume File"))?;
    access::enforce(ctx, "volume", &id, action)?;
    let volume = lookup(&id, ctx)?;
    Ok((id, volume, path))
}

fn read(file: &FilePath, args: &[JsValue], text: bool, ctx: &mut Context) -> JsResult<JsPromise> {
    let (id, path) = file.clone();
    access::enforce(ctx, "volume", &id, "read")?;
    let volume = lookup(&id, ctx)?;
    let offset = byte_count(&option(args, "offset", ctx)?, "offset")?.unwrap_or(0);
    let size = byte_count(&option(args, "size", ctx)?, "size")?;
    Ok(JsPromise::from_async_fn(
        async move |ctx| {
            let description = format!("read volume '{id}', file '{path}'");
            let bytes = tokio::task::spawn_blocking(move || volume.read_range(&path, offset, size))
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
        },
        ctx,
    ))
}

// The initial check already audited admission. Only a revocation changes that decision.
fn recheck(ctx: &mut Context, id: &str, action: &str) -> JsResult<()> {
    if access::policy(ctx).permitted("volume", id, action) {
        return Ok(());
    }
    access::enforce(ctx, "volume", id, action)
}

fn write(file: &FilePath, args: &[JsValue], ctx: &mut Context) -> JsResult<JsPromise> {
    let (id, path) = file.clone();
    access::enforce(ctx, "volume", &id, "write")?;
    let volume = lookup(&id, ctx)?;
    volume
        .ensure_writable()
        .map_err(|e| error(format!("volume '{id}': {e}")))?;
    let object = args
        .get_or_undefined(0)
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("expected a Uint8Array"))?;
    let bytes = crate::bindings::bytes::copy(JsUint8Array::from_object(object)?, ctx)?;
    Ok(JsPromise::from_async_fn(
        async move |ctx| {
            recheck(&mut ctx.borrow_mut(), &id, "write")?;
            let description = format!("write volume '{id}', file '{path}'");
            tokio::task::spawn_blocking(move || volume.write(&path, &bytes))
                .await
                .map_err(error)?
                .map_err(|e| error(format!("{description}: {e}")))?;
            Ok(JsValue::undefined())
        },
        ctx,
    ))
}

fn file(id: &str, path: String, ctx: &mut Context) -> JsResult<JsValue> {
    let key = (id.to_owned(), path.clone());
    let handle = FileHandle(key.clone());
    let read_bytes = NativeFunction::from_copy_closure_with_captures(
        |_, args, key, ctx| promise(read(key, args, false, ctx), ctx),
        key.clone(),
    );
    let read_text = NativeFunction::from_copy_closure_with_captures(
        |_, _, key, ctx| promise(read(key, &[], true, ctx), ctx),
        key.clone(),
    );
    let write = NativeFunction::from_copy_closure_with_captures(
        |_, args, key, ctx| promise(write(key, args, ctx), ctx),
        key,
    );
    let obj = ObjectInitializer::with_native_data(handle, ctx)
        .property(js_string!("path"), js_string!(path), Attribute::ENUMERABLE)
        .function(read_bytes, js_string!("read"), 0)
        .function(read_text, js_string!("readText"), 0)
        .function(write, js_string!("write"), 1)
        .build();
    obj.set_integrity_level(IntegrityLevel::Frozen, ctx)?;
    Ok(obj.into())
}

fn volume_id(this: &JsValue) -> JsResult<String> {
    this.as_object()
        .and_then(|o| o.downcast_ref::<VolumeClass>().map(|v| v.0.clone()))
        .ok_or_else(|| {
            JsNativeError::typ()
                .with_message("expected a Volume instance")
                .into()
        })
}

fn find(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = volume_id(this)?;
    access::enforce(ctx, "volume", &id, "list")?;
    let volume = lookup(&id, ctx)?;
    let value = option(args, "filter", ctx)?;
    let filter = if value.is_undefined() {
        None
    } else {
        Some(
            value
                .as_callable()
                .ok_or_else(|| JsNativeError::typ().with_message("expected a file filter"))?,
        )
    };

    let pooled = fiber::active();
    let interrupted = |_| error("volume listing interrupted");
    let paths = if pooled {
        let result = fiber::wait(ctx, crate::executor::blocking(move || volume.list()))
            .map_err(interrupted)?;
        recheck(ctx, &id, "list")?;
        result.map_err(error)?
    } else {
        volume.list()
    }
    .map_err(|e| error(format!("find volume '{id}': {e}")))?;
    let mut files = Vec::new();
    // Only the owning JS context can build handles and call the filter.
    for (index, path) in paths.into_iter().enumerate() {
        if pooled && index > 0 && index % 64 == 0 {
            fiber::wait(ctx, tokio::task::yield_now()).map_err(interrupted)?;
            recheck(ctx, &id, "list")?;
        }
        let entry = file(&id, path, ctx)?;
        if let Some(filter) = &filter {
            let include = filter.call(&JsValue::undefined(), std::slice::from_ref(&entry), ctx)?;
            if !include.as_boolean().ok_or_else(|| {
                JsNativeError::typ().with_message("expected a boolean filter result")
            })? {
                continue;
            }
        }
        files.push(entry);
    }
    if pooled {
        recheck(ctx, &id, "list")?;
    }
    Ok(JsArray::from_iter(files, ctx).into())
}

fn get(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = string(args.get_or_undefined(0))?;
    if !access::visible(ctx, "volume", &id) {
        return Err(JsNativeError::reference()
            .with_message(format!("unknown volume '{id}'"))
            .into());
    }
    lookup(&id, ctx)?;
    Ok(VolumeClass::from_data(VolumeClass(id), ctx)?.into())
}

fn get_file(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = volume_id(this)?;
    let path = string(args.get_or_undefined(0))?;
    Volume::validate(&path).map_err(|e| JsNativeError::typ().with_message(e.to_string()))?;
    file(&id, path, ctx)
}

#[derive(Trace, Finalize, JsData)]
struct VolumeClass(String);

impl Class for VolumeClass {
    const NAME: &'static str = "Volume";
    const ATTRIBUTES: Attribute = Attribute::empty();

    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        class
            .static_method(js_string!("get"), 1, NativeFunction::from_fn_ptr(get))
            .method(js_string!("get"), 1, NativeFunction::from_fn_ptr(get_file))
            .method(js_string!("find"), 0, NativeFunction::from_fn_ptr(find));
        Ok(())
    }

    fn data_constructor(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<Self> {
        Err(JsNativeError::typ()
            .with_message("use Volume.get(id)")
            .into())
    }
}

pub(crate) fn register(ctx: &mut Context, volumes: Volumes) -> JsResult<()> {
    ctx.insert_data(volumes);
    ctx.register_global_class::<VolumeClass>()
}
