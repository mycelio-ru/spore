mod builder;
use super::*;
use crate::agents::requests::{Command as WorkerCommand, Reply};
use crate::{
    agents::artifacts::{
        VersionData,
        api::{Answer, Change, Query, Target},
    },
    bindings::{
        agent,
        volume::{byte_count, option},
    },
};
use boa_engine::object::builtins::{JsArray, JsPromise, JsUint8Array};
use std::sync::Arc;

#[derive(Trace, Finalize, JsData)]
struct Artifacts(#[unsafe_ignore_trace] Target);

pub(super) fn install(parent: &JsObject, record: Target, ctx: &mut Context) -> JsResult<()> {
    let context = matches!(record, Target::Context(..));
    let mut object = ObjectInitializer::with_native_data(Artifacts(record), ctx);
    if context {
        object
            .function(
                NativeFunction::from_fn_ptr(|this, args, ctx| {
                    let name = args
                        .get_or_undefined(0)
                        .as_string()
                        .and_then(|s| s.to_std_string().ok())
                        .filter(|s| !s.trim().is_empty())
                        .ok_or_else(|| invalid("expected artifact name"))?;
                    remove_context(this, Some(name), ctx)
                }),
                js_string!("delete"),
                1,
            )
            .function(
                NativeFunction::from_fn_ptr(|this, _, ctx| remove_context(this, None, ctx)),
                js_string!("clear"),
                0,
            );
    }
    let obj = object
        .function(
            NativeFunction::from_fn_ptr(builder::create),
            js_string!("create"),
            1,
        )
        .function(NativeFunction::from_fn_ptr(find), js_string!("find"), 1)
        .function(NativeFunction::from_fn_ptr(get), js_string!("get"), 1)
        .build();
    obj.set_integrity_level(IntegrityLevel::Frozen, ctx)?;
    parent.create_data_property_or_throw(js_string!("artifacts"), obj, ctx)?;
    Ok(())
}

pub(in crate::bindings) fn query(target: Target, op: Query, ctx: &mut Context) -> JsResult<Answer> {
    if ctx.get_data::<Client>().is_some() {
        let owner = target.owner().to_owned();
        let Reply::Artifact(answer) =
            worker::request(ctx, &owner, WorkerCommand::Artifact(target, op))?
        else {
            unreachable!()
        };
        return Ok(answer);
    }
    let registry = ctx.get_data::<Registry>().expect("registered agents");
    registry
        .artifact_query(access::policy(ctx), &target, op)
        .map_err(|e| crate::errors::SporeError::from(e).into_js(ctx))
}

fn change(target: Target, op: Change, ctx: &mut Context) -> JsResult<JsValue> {
    // Preserve synchronous permission errors, then recheck on dispatch.
    query(target.clone(), Query::Check(op.permission()), ctx)?;
    Ok(JsPromise::from_async_fn(
        async move |ctx| {
            let result = async {
                {
                    let tx = ctx.borrow().get_data::<Client>().cloned();
                    if let Some(tx) = tx {
                        let owner = target.owner().to_owned();
                        let Reply::Changed(value) =
                            Request::send(&tx, owner, WorkerCommand::ChangeArtifact(target, op))
                                .await?
                        else {
                            unreachable!()
                        };
                        return Ok(value);
                    }
                }
                let registry = ctx
                    .borrow()
                    .get_data::<Registry>()
                    .expect("registered agents")
                    .clone();
                let caller = access::policy(&ctx.borrow()).clone();
                registry.change_artifact(&caller, &target, op).await
            }
            .await;
            let mut ctx = ctx.borrow_mut();
            match result.map_err(|e| crate::errors::SporeError::from(e).into_js(&mut ctx))? {
                Some(data) => wrap(data, &mut ctx),
                None => Ok(JsValue::undefined()),
            }
        },
        ctx,
    )
    .into())
}

fn remove_context(this: &JsValue, name: Option<String>, ctx: &mut Context) -> JsResult<JsValue> {
    let source = collection_source(this)?;
    if !matches!(source, Target::Context(..)) {
        return Err(invalid("expected context artifacts"));
    }
    change(source, Change::Delete(name), ctx)
}

fn collection_source(this: &JsValue) -> JsResult<Target> {
    this.as_object()
        .and_then(|o| o.downcast_ref::<Artifacts>().map(|c| c.0.clone()))
        .ok_or_else(|| invalid("expected artifact collection"))
}

fn list(source: Target, ctx: &mut Context) -> JsResult<Vec<Arc<VersionData>>> {
    let Answer::Versions(versions) = query(source, Query::List, ctx)? else {
        unreachable!()
    };
    Ok(versions)
}

#[derive(Trace, Finalize, JsData)]
struct History(#[unsafe_ignore_trace] Arc<VersionData>);

fn history(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let v = this
        .as_object()
        .and_then(|o| o.downcast_ref::<History>().map(|h| h.0.clone()))
        .ok_or_else(|| invalid("expected artifact history"))?;
    agent::filtered(
        args,
        list(Target::Version(v), ctx)?,
        |v, ctx| wrap(v, ctx).map(Some),
        ctx,
    )
}

pub(in crate::bindings) fn inputs(
    value: &JsValue,
    ctx: &mut Context,
) -> JsResult<Vec<Arc<VersionData>>> {
    let array = JsArray::from_object(
        value
            .as_object()
            .ok_or_else(|| invalid("expected Artifact array"))?,
    )?;
    let mut keys = std::collections::HashSet::new();
    let mut inputs = Vec::new();
    for i in 0..array.length(ctx)? {
        let v = handle(&array.get(i, ctx)?)?;
        query(Target::Version(v.clone()), Query::Check("view"), ctx)?;
        if !keys.insert((v.file.name.clone(), v.number)) {
            return Err(invalid("duplicate input artifact name and version"));
        }
        inputs.push(v);
    }
    Ok(inputs)
}

fn handle(this: &JsValue) -> JsResult<Arc<VersionData>> {
    let v = this
        .as_object()
        .and_then(|o| o.downcast_ref::<Artifact>().map(|h| h.0.clone()))
        .ok_or_else(|| invalid("expected Artifact"))?;
    Ok(v)
}

fn find(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    agent::filtered(
        args,
        list(collection_source(this)?, ctx)?,
        |v, ctx| wrap(v, ctx).map(Some),
        ctx,
    )
}

fn get(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let name = args
        .get_or_undefined(0)
        .as_string()
        .and_then(|s| s.to_std_string().ok())
        .ok_or_else(|| invalid("expected artifact name"))?;
    let number = byte_count(
        &option(args.get(1..).unwrap_or_default(), "version", ctx)?,
        "version",
    )?;
    let Answer::Versions(mut items) =
        query(collection_source(this)?, Query::Get(name, number), ctx)?
    else {
        unreachable!()
    };
    let item = items
        .pop()
        .ok_or_else(|| JsNativeError::reference().with_message("unknown artifact version"))?;
    wrap(item, ctx)
}

#[derive(Trace, Finalize, JsData)]
pub(super) struct Artifact(#[unsafe_ignore_trace] Arc<VersionData>);

pub(in crate::bindings) fn wrap(v: Arc<VersionData>, ctx: &mut Context) -> JsResult<JsValue> {
    agent::active(&v.owner, "view", ctx)?;
    let obj = Artifact::from_data(Artifact(v.clone()), ctx)?;
    for (key, value) in [
        ("id", v.file.id.as_str()),
        ("name", &v.file.name),
        ("contextId", v.context.as_str()),
        ("mimeType", &v.file.mime_type),
        ("checksum", &v.file.checksum),
    ] {
        obj.create_data_property_or_throw(js_string!(key), js_string!(value), ctx)?;
    }
    if let Some(task_id) = &v.task_id {
        obj.create_data_property_or_throw(js_string!("taskId"), js_string!(task_id.as_str()), ctx)?;
    }
    let versions = ObjectInitializer::with_native_data(History(v.clone()), ctx)
        .function(NativeFunction::from_fn_ptr(history), js_string!("find"), 1)
        .build();
    versions.set_integrity_level(IntegrityLevel::Frozen, ctx)?;
    obj.create_data_property_or_throw(js_string!("versions"), versions, ctx)?;
    let metadata = JsValue::from_json(&v.file.metadata, ctx)?;
    crate::bindings::freeze(&metadata, ctx)?;
    obj.create_data_property_or_throw(js_string!("metadata"), metadata, ctx)?;
    obj.create_data_property_or_throw(js_string!("size"), v.file.size as f64, ctx)?;
    obj.create_data_property_or_throw(js_string!("version"), v.number as f64, ctx)?;
    obj.create_data_property_or_throw(js_string!("createdAt"), v.created_at as f64, ctx)?;
    obj.set_integrity_level(IntegrityLevel::Frozen, ctx)?;
    Ok(obj.into())
}

impl Class for Artifact {
    const NAME: &'static str = "Artifact";
    const ATTRIBUTES: Attribute = Attribute::empty();

    fn data_constructor(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<Self> {
        Err(invalid("use task.artifacts or context.artifacts"))
    }
    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        class
            .static_method(
                js_string!("builder"),
                0,
                NativeFunction::from_fn_ptr(builder::builder),
            )
            .method(
                js_string!("update"),
                1,
                NativeFunction::from_fn_ptr(builder::update),
            )
            .method(
                js_string!("restore"),
                0,
                NativeFunction::from_fn_ptr(builder::restore),
            );
        let pinned = FunctionObjectBuilder::new(
            class.context().realm(),
            NativeFunction::from_fn_ptr(|this, _, ctx| {
                let Answer::Pinned(value) =
                    query(Target::Version(handle(this)?), Query::Check("view"), ctx)?
                else {
                    unreachable!()
                };
                Ok(value.into())
            }),
        )
        .build();
        class.accessor(
            js_string!("pinned"),
            Some(pinned),
            None,
            Attribute::ENUMERABLE,
        );
        class.method(
            js_string!("delete"),
            0,
            NativeFunction::from_fn_ptr(|this, _, ctx| {
                change(Target::Version(handle(this)?), Change::Delete(None), ctx)
            }),
        );
        for (method, value) in [("pin", true), ("unpin", false)] {
            class.method(
                js_string!(method),
                0,
                NativeFunction::from_copy_closure(move |this, _, ctx| {
                    query(Target::Version(handle(this)?), Query::Pin(value), ctx)?;
                    Ok(JsValue::undefined())
                }),
            );
        }
        for method in ["previous", "next", "latest"] {
            class.method(
                js_string!(method),
                0,
                NativeFunction::from_copy_closure(move |this, _, ctx| {
                    let current = handle(this)?;
                    let mut items = list(Target::Version(current.clone()), ctx)?.into_iter();
                    let selected = match method {
                        "previous" => items.rfind(|v| v.number < current.number),
                        "next" => items.find(|v| v.number > current.number),
                        _ => items.next_back(),
                    };
                    selected.map_or_else(|| Ok(JsValue::undefined()), |v| wrap(v, ctx))
                }),
            );
        }
        for method in ["text", "read", "json", "image"] {
            if method == "image"
                && !class
                    .context()
                    .has_global_class::<crate::bindings::image::Frame>()
            {
                continue;
            }
            class.method(
                js_string!(method),
                0,
                NativeFunction::from_copy_closure(move |this, args, ctx| {
                    let v = handle(this)?;
                    let (offset, length) = if method == "read" {
                        (
                            byte_count(&option(args, "offset", ctx)?, "offset")?.unwrap_or(0),
                            byte_count(&option(args, "length", ctx)?, "length")?
                                .unwrap_or(u64::MAX),
                        )
                    } else {
                        (0, u64::MAX)
                    };
                    let Answer::File(file) = query(Target::Version(v.clone()), Query::Open, ctx)?
                    else {
                        unreachable!()
                    };
                    Ok(JsPromise::from_async_fn(
                        async move |ctx| {
                            let bytes = file.read_async().await.map_err(|e| {
                                crate::errors::SporeError::from(e).into_js(&mut ctx.borrow_mut())
                            })?;
                            let check = || {
                                query(
                                    Target::Version(v.clone()),
                                    Query::Check("view"),
                                    &mut ctx.borrow_mut(),
                                )
                            };
                            check()?;
                            if method == "json" {
                                let value = crate::bindings::codec::unmarshal(
                                    Arc::new(bytes),
                                    &mut ctx.borrow_mut(),
                                );
                                check()?;
                                return value;
                            }
                            if method == "image" {
                                let decoded = crate::executor::blocking(move || {
                                    image::Image::decode_jpeg(&bytes)
                                })
                                .await;
                                check()?;
                                let frame = decoded
                                    .map_err(boa_engine::JsError::from_rust)?
                                    .map_err(|_| invalid("expected JPEG artifact"))?;
                                return crate::bindings::image::wrap(
                                    std::sync::Arc::new(frame),
                                    &mut ctx.borrow_mut(),
                                );
                            }
                            if method == "text" {
                                return Ok(js_string!(
                                    String::from_utf8(bytes)
                                        .map_err(|_| invalid("invalid UTF-8"))?
                                )
                                .into());
                            }
                            let data = bytes
                                .into_iter()
                                .skip(offset as usize)
                                .take(length as usize);
                            Ok(JsUint8Array::from_iter(data, &mut ctx.borrow_mut())?.into())
                        },
                        ctx,
                    )
                    .into())
                }),
            );
        }
        Ok(())
    }
}
