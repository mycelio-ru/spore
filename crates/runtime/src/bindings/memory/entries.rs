mod relations;
mod search;
use super::*;
use crate::bindings::volume::option;
use crate::memory::{Change, Selection};
use boa_engine::object::{FunctionObjectBuilder, builtins::JsPromise};
use serde_json::Value;

#[derive(Clone, Trace, Finalize, JsData)]
pub(super) struct Entries(#[unsafe_ignore_trace] pub(super) Area);

#[derive(Clone, Trace, Finalize, JsData)]
pub(in crate::bindings) struct MemoryEntry {
    id: String,
    entries: Entries,
    version: i64,
    expected: i64,
}

#[derive(Trace, Finalize, JsData)]
struct History {
    id: String,
    entries: Entries,
}

fn entry(this: &JsValue) -> JsResult<MemoryEntry> {
    this.as_object()
        .and_then(|obj| obj.downcast_ref::<MemoryEntry>().map(|e| e.clone()))
        .ok_or_else(|| invalid("expected MemoryEntry"))
}

fn number(value: &Value) -> JsResult<i64> {
    value
        .as_i64()
        .filter(|v| *v > 0 && *v < i64::MAX)
        .ok_or_else(missing)
}

fn collection(this: &JsValue) -> JsResult<Entries> {
    this.as_object()
        .and_then(|o| o.downcast_ref::<Entries>().map(|e| e.clone()))
        .ok_or_else(|| invalid("expected memory entries"))
}

impl Entries {
    pub(super) fn authorize(
        &self,
        ctx: &mut Context,
        action: &str,
    ) -> JsResult<(crate::access::Access, Option<u64>, Option<Arc<Scratch>>)> {
        let area = &self.0;
        let Some((owner, task)) = &area.task else {
            if area.scratch.is_none() {
                access::enforce(ctx, "memory", &area.resource, action)?;
            }
            return Ok((access::policy(ctx).clone(), None, area.scratch.clone()));
        };
        let view = task_view(owner, task, &area.resource, ctx)?
            .filter(|v| {
                v.kind() == area.kind
                    && v.subject == area.subject
                    && (action != "write" || v.writable)
                    && v.policy.enforce("memory", &area.resource, action)
            })
            .ok_or_else(|| access::denied_error(ctx))?;
        if !view.policy.owns_snapshot(&area.resource) {
            access::enforce(ctx, "memory", &area.resource, action)?;
        }
        Ok((view.policy, Some(view.revision), view.scratch))
    }

    fn read(
        &self,
        selection: Selection<'_>,
        ctx: &mut Context,
    ) -> JsResult<(Vec<Value>, crate::access::Access)> {
        let (policy, _, scratch) = self.authorize(ctx, "read")?;
        if let Some(notes) = scratch {
            return Ok((notes.entries(selection), policy));
        }
        let rows = wait(ctx, registry(ctx).entries(&self.0, selection))?;
        let (policy, _, _) = self.authorize(ctx, "read")?;
        Ok((rows, policy))
    }

    fn handle(
        &self,
        id: &str,
        version: i64,
        expected: i64,
        ctx: &mut Context,
    ) -> JsResult<JsValue> {
        let handle = MemoryEntry::from_data(
            MemoryEntry {
                id: id.into(),
                entries: self.clone(),
                version,
                expected,
            },
            ctx,
        )?;
        handle.create_data_property_or_throw(js_string!("id"), js_string!(id), ctx)?;
        let versions = ObjectInitializer::with_native_data(
            History {
                id: id.into(),
                entries: self.clone(),
            },
            ctx,
        )
        .function(NativeFunction::from_fn_ptr(history), js_string!("find"), 1)
        .build();
        versions.set_integrity_level(IntegrityLevel::Frozen, ctx)?;
        handle.create_data_property_or_throw(js_string!("versions"), versions, ctx)?;
        handle.set_integrity_level(IntegrityLevel::Frozen, ctx)?;
        Ok(handle.into())
    }
}

fn missing() -> boa_engine::JsError {
    JsNativeError::reference()
        .with_message("unknown memory entry")
        .into()
}

fn get(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let entries = collection(this)?;
    let id = resource_id(args)?;
    let (rows, _) = entries.read(Selection::Get(&id), ctx)?;
    let version = number(&rows.first().ok_or_else(missing)?["version"])?;
    entries.handle(&id, version, version, ctx)
}

fn key(args: &[JsValue], ctx: &mut Context) -> JsResult<Option<String>> {
    let key = option(args, "key", ctx)?;
    (!key.is_undefined())
        .then(|| resource_id(&[key]))
        .transpose()
}

fn find(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let entries = collection(this)?;
    let query = option(args, "query", ctx)?;
    let related = option(args, "relatedTo", ctx)?;
    if !query.is_undefined() || !related.is_undefined() {
        return Ok(search::start(entries, args, query, related, ctx)
            .or_else(|e| JsPromise::reject(e, ctx))?
            .into());
    }
    for name in [
        "scope",
        "subject",
        "userId",
        "mode",
        "limit",
        "threshold",
        "relation",
        "direction",
    ] {
        if !option(args, name, ctx)?.is_undefined() {
            return Err(invalid("unsupported memory find option"));
        }
    }
    let key = key(args, ctx)?;
    let (rows, _) = entries.read(Selection::Find(key.as_deref()), ctx)?;
    filtered(
        args,
        rows,
        |row, ctx| {
            entries.authorize(ctx, "read")?;
            let version = number(&row["version"])?;
            entries
                .handle(
                    row["id"].as_str().ok_or_else(missing)?,
                    version,
                    version,
                    ctx,
                )
                .map(Some)
        },
        ctx,
    )
}

fn history(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let (entries, id) = this
        .as_object()
        .and_then(|obj| {
            obj.downcast_ref::<History>()
                .map(|h| (h.entries.clone(), h.id.clone()))
        })
        .ok_or_else(|| invalid("expected memory entry history"))?;
    let (rows, _) = entries.read(Selection::History(&id), ctx)?;
    filtered(
        args,
        rows,
        |row, ctx| {
            entries.authorize(ctx, "read")?;
            entries
                .handle(&id, number(&row["version"])?, number(&row["head"])?, ctx)
                .map(Some)
        },
        ctx,
    )
}

fn update(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let entry = entry(this)?;
    if args.len() != 1 {
        return Err(invalid("expected new memory content"));
    }
    let content = crate::bindings::tree(&args[0], ctx)?;
    entry.revise(Some(content), ctx)
}

fn pin_or_delete(
    this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
    pin: Option<bool>,
) -> JsResult<JsValue> {
    if !args.is_empty() {
        return Err(invalid("expected no arguments"));
    }
    let entry = entry(this)?;
    Ok(JsPromise::from_async_fn(
        async move |ctx| {
            let (policy, revision, scratch) =
                entry.entries.authorize(&mut ctx.borrow_mut(), "write")?;
            if let Some(notes) = scratch {
                notes
                    .pin_or_delete(&entry.id, entry.version, pin)
                    .map_err(|e| errors::into_js(e, &mut ctx.borrow_mut()))?;
                return Ok(JsValue::undefined());
            }
            let db = registry(&ctx.borrow());
            db.pin_or_delete(
                &entry.entries.0,
                &policy,
                revision,
                &entry.id,
                entry.version,
                pin,
            )
            .await
            .map_err(|e| errors::into_js(e, &mut ctx.borrow_mut()))?;
            Ok(JsValue::undefined())
        },
        ctx,
    )
    .into())
}

fn restore(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    if !args.is_empty() {
        return Err(invalid("restore takes no arguments"));
    }
    entry(this)?.revise(None, ctx)
}

impl MemoryEntry {
    fn revise(self, content: Option<Value>, ctx: &mut Context) -> JsResult<JsValue> {
        publish(
            self.entries.clone(),
            Change::Revise {
                id: self.id.clone(),
                version: self.version,
                expected: self.expected,
                content,
            },
            ctx,
        )
    }
}

fn create(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let entries = collection(this)?;
    if args.len() != 1 {
        return Err(invalid("expected one memory entry"));
    }
    let data = builder::data(&args[0])?;
    if data.get("messageId").is_some() && entries.0.task.is_none() {
        return Err(invalid("a source message requires task memory"));
    }
    publish(entries, Change::Create(data), ctx)
}

fn publish(entries: Entries, change: Change, ctx: &mut Context) -> JsResult<JsValue> {
    Ok(JsPromise::from_async_fn(
        async move |ctx| {
            let (policy, revision, scratch) = entries.authorize(&mut ctx.borrow_mut(), "write")?;
            if let Some(notes) = scratch {
                let (id, version) = notes
                    .publish(change)
                    .map_err(|e| errors::into_js(e, &mut ctx.borrow_mut()))?;
                return entries.handle(&id, version, version, &mut ctx.borrow_mut());
            }
            let db = registry(&ctx.borrow());
            if let Change::Create(data) = &change
                && let Some(items) = data["artifacts"].as_array()
            {
                for link in items {
                    links::resolve(link, &policy, &mut ctx.borrow_mut())?;
                }
            }
            let result = db.publish(&entries.0, &policy, revision, change).await;
            let mut ctx = ctx.borrow_mut();
            let (id, version) = result.map_err(|e| errors::into_js(e, &mut ctx))?;
            entries.handle(&id, version, version, &mut ctx)
        },
        ctx,
    )
    .into())
}

pub(super) fn install(object: &JsObject, area: Area, ctx: &mut Context) -> JsResult<()> {
    relations::install(object, Entries(area.clone()), ctx)?;
    let collection = ObjectInitializer::with_native_data(Entries(area), ctx)
        .function(NativeFunction::from_fn_ptr(get), js_string!("get"), 1)
        .function(NativeFunction::from_fn_ptr(find), js_string!("find"), 1)
        .function(NativeFunction::from_fn_ptr(create), js_string!("create"), 1)
        .build();
    collection.set_integrity_level(IntegrityLevel::Frozen, ctx)?;
    object.create_data_property_or_throw(js_string!("entries"), collection, ctx)?;
    Ok(())
}

impl Class for MemoryEntry {
    const NAME: &'static str = "MemoryEntry";
    const ATTRIBUTES: Attribute = Attribute::empty();

    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        class.static_method(
            js_string!("builder"),
            0,
            NativeFunction::from_fn_ptr(builder::builder),
        );
        class
            .method(
                js_string!("relate"),
                2,
                NativeFunction::from_fn_ptr(relations::relate),
            )
            .method(js_string!("update"), 1, NativeFunction::from_fn_ptr(update))
            .method(
                js_string!("restore"),
                0,
                NativeFunction::from_fn_ptr(restore),
            );
        for (name, pin) in [
            ("pin", Some(true)),
            ("unpin", Some(false)),
            ("delete", None),
        ] {
            class.method(
                js_string!(name),
                0,
                NativeFunction::from_copy_closure(move |this, args, ctx| {
                    pin_or_delete(this, args, ctx, pin)
                }),
            );
        }
        for name in [
            "pinned",
            "source",
            "artifacts",
            "version",
            "key",
            "kind",
            "content",
            "metadata",
            "tags",
            "importance",
            "createdAt",
            "updatedAt",
            "expiresAt",
        ] {
            let read = NativeFunction::from_copy_closure(move |this, _, ctx| {
                let e = entry(this)?;
                let (mut rows, policy) = e
                    .entries
                    .read(Selection::Field(&e.id, e.version, name), ctx)?;
                let row = rows.pop().ok_or_else(missing)?;
                if name == "source" || name == "artifacts" {
                    let value = links::read(name, &row, &policy, ctx)?;
                    e.entries.authorize(ctx, "read")?;
                    return Ok(value);
                }
                let Some(value) = row.get(name).filter(|v| name == "content" || !v.is_null())
                else {
                    return Ok(JsValue::undefined());
                };
                let value = JsValue::from_json(value, ctx)?;
                crate::bindings::freeze(&value, ctx)?;
                Ok(value)
            });
            let getter = FunctionObjectBuilder::new(class.context().realm(), read).build();
            class.accessor(js_string!(name), Some(getter), None, Attribute::ENUMERABLE);
        }
        Ok(())
    }

    fn data_constructor(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<Self> {
        Err(invalid("use MemoryEntry.builder()"))
    }
}
