use super::*;
use crate::memory::RelationChange;

#[derive(Trace, Finalize, JsData)]
struct Relations(Entries);

#[derive(Clone, Trace, Finalize, JsData)]
struct Edge {
    entries: Entries,
    id: String,
}

fn collection(this: &JsValue) -> JsResult<Entries> {
    this.as_object()
        .and_then(|o| o.downcast_ref::<Relations>().map(|r| r.0.clone()))
        .ok_or_else(|| invalid("expected memory relations"))
}

fn edge(this: &JsValue) -> JsResult<Edge> {
    this.as_object()
        .and_then(|o| o.downcast_ref::<Edge>().map(|e| e.clone()))
        .ok_or_else(|| invalid("expected a memory relation"))
}

fn missing() -> boa_engine::JsError {
    JsNativeError::reference()
        .with_message("unknown memory relation")
        .into()
}

fn handle(entries: Entries, id: String, ctx: &mut Context) -> JsResult<JsValue> {
    let realm = ctx.realm().clone();
    let mut object = ObjectInitializer::with_native_data(
        Edge {
            entries,
            id: id.clone(),
        },
        ctx,
    );
    object
        .property(
            js_string!("id"),
            js_string!(id.as_str()),
            Attribute::ENUMERABLE,
        )
        .function(NativeFunction::from_fn_ptr(delete), js_string!("delete"), 0);
    for name in ["from", "to", "type", "createdAt", "source"] {
        let read = NativeFunction::from_copy_closure(move |this, _, ctx| {
            let e = edge(this)?;
            let (mut rows, policy) = e.entries.read(Selection::Relations(Some(&e.id)), ctx)?;
            let row = rows.pop().ok_or_else(missing)?;
            if name == "source" {
                let value = links::read(name, &row, &policy, ctx)?;
                e.entries.authorize(ctx, "read")?;
                return Ok(value);
            }
            JsValue::from_json(&row[name], ctx)
        });
        let getter = FunctionObjectBuilder::new(&realm, read).build();
        object.accessor(js_string!(name), Some(getter), None, Attribute::ENUMERABLE);
    }
    let object = object.build();
    object.set_integrity_level(IntegrityLevel::Frozen, ctx)?;
    Ok(object.into())
}

fn get(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let entries = collection(this)?;
    let id = resource_id(args)?;
    let (rows, _) = entries.read(Selection::Relations(Some(&id)), ctx)?;
    if rows.is_empty() {
        return Err(missing());
    }
    handle(entries, id, ctx)
}

fn find(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let entries = collection(this)?;
    let (rows, _) = entries.read(Selection::Relations(None), ctx)?;
    let result = filtered(
        args,
        rows,
        |row, ctx| {
            entries.authorize(ctx, "read")?;
            let id = row["id"].as_str().ok_or_else(missing)?;
            handle(entries.clone(), id.into(), ctx).map(Some)
        },
        ctx,
    )?;
    entries.authorize(ctx, "read")?;
    Ok(result)
}

fn create(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let entries = collection(this)?;
    if args.len() != 1 {
        return Err(invalid("expected one relation"));
    }
    let from = resource_id(&[option(args, "from", ctx)?])?;
    let to = resource_id(&[option(args, "to", ctx)?])?;
    let kind = resource_id(&[option(args, "type", ctx)?])?;
    change(entries, RelationChange::Create { from, to, kind }, ctx)
}

pub(super) fn relate(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    if args.len() != 2 {
        return Err(invalid("expected a memory entry and relation options"));
    }
    let from = entry(this)?;
    let to = entry(&args[0])?;
    let kind = resource_id(&[option(&args[1..], "type", ctx)?])?;
    let (a, b) = (&from.entries.0, &to.entries.0);
    if a.resource != b.resource || a.kind != b.kind || a.subject != b.subject {
        return Err(invalid("memory relation endpoints must share a scope"));
    }
    to.entries.authorize(ctx, "read")?;
    change(
        from.entries.clone(),
        RelationChange::Create {
            from: from.id.clone(),
            to: to.id.clone(),
            kind,
        },
        ctx,
    )
}

fn delete(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    if !args.is_empty() {
        return Err(invalid("delete takes no arguments"));
    }
    let e = edge(this)?;
    change(e.entries.clone(), RelationChange::Delete(e.id.clone()), ctx)
}

fn change(entries: Entries, change: RelationChange, ctx: &mut Context) -> JsResult<JsValue> {
    Ok(JsPromise::from_async_fn(
        async move |ctx| {
            let (policy, revision, scratch) = entries.authorize(&mut ctx.borrow_mut(), "write")?;
            let result = if let Some(notes) = scratch {
                notes.relate(change)
            } else {
                let db = registry(&ctx.borrow());
                db.relate(&entries.0, &policy, revision, change).await
            };
            let mut ctx = ctx.borrow_mut();
            match result.map_err(|e| errors::into_js(e, &mut ctx))? {
                Some(id) => handle(entries, id, &mut ctx),
                None => Ok(JsValue::undefined()),
            }
        },
        ctx,
    )
    .into())
}

pub(super) fn install(object: &JsObject, entries: Entries, ctx: &mut Context) -> JsResult<()> {
    let collection = ObjectInitializer::with_native_data(Relations(entries), ctx)
        .function(NativeFunction::from_fn_ptr(get), js_string!("get"), 1)
        .function(NativeFunction::from_fn_ptr(find), js_string!("find"), 1)
        .function(NativeFunction::from_fn_ptr(create), js_string!("create"), 1)
        .build();
    collection.set_integrity_level(IntegrityLevel::Frozen, ctx)?;
    object.create_data_property_or_throw(js_string!("relations"), collection, ctx)?;
    Ok(())
}
