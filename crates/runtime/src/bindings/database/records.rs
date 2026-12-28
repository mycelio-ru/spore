use super::*;
use database::surrealdb::{
    opt::{PatchOp, Resource},
    types::{RecordIdKey, SurrealValue},
};

pub(super) fn target(v: &JsValue, ctx: &mut Context) -> JsResult<Value> {
    if v.is_string() {
        let name = string(v)?;
        if name.trim().is_empty() {
            return Err(invalid("table name must not be empty"));
        }
        return Ok(Value::Table(Table::new(name)));
    }
    match value::input(v, ctx)? {
        r @ (Value::Table(_) | Value::RecordId(_) | Value::Object(_) | Value::Array(_)) => Ok(r),
        _ => Err(invalid("expected table name or record ID")),
    }
}
#[derive(Clone, Copy)]
enum Operation {
    Create,
    Insert,
    Update,
    Upsert,
}
#[derive(Trace, Finalize, JsData)]
pub(super) struct Write {
    #[unsafe_ignore_trace]
    scope: Scope,
    #[unsafe_ignore_trace]
    target: Value,
    #[unsafe_ignore_trace]
    operation: Operation,
}
fn builder(
    this: &JsValue,
    args: &[JsValue],
    op: Operation,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let data = Write {
        scope: scope(this)?,
        target: target(args.get_or_undefined(0), ctx)?,
        operation: op,
    };
    Ok(Write::from_data(data, ctx)?.into())
}

fn single(target: &Value) -> bool {
    matches!(target,Value::RecordId(id) if !matches!(id.key, RecordIdKey::Range(_)))
}

pub(super) fn resource(v: Value) -> JsResult<Resource> {
    match v {
        Value::Table(t) => Ok(Resource::Table(t)),
        Value::RecordId(r) => match r.key {
            RecordIdKey::Range(range) => Resource::Table(r.table)
                .with_range(*range)
                .map_err(|e| error(e).into()),
            _ => Ok(Resource::RecordId(r)),
        },
        Value::Object(o) => Ok(Resource::Object(o)),
        Value::Array(a) => Ok(Resource::Array(a.into_vec())),
        _ => Err(invalid("invalid database resource")),
    }
}

fn patches(v: Value) -> JsResult<Vec<PatchOp>> {
    let Value::Array(array) = v else {
        return Err(invalid("patch must be an array"));
    };
    array
        .into_iter()
        .map(|item| {
            let mut o = Object::from_value(item).map_err(error)?;
            let name = String::from_value(o.remove("op").unwrap_or_default()).map_err(error)?;
            let path = String::from_value(o.remove("path").unwrap_or_default()).map_err(error)?;
            let data = || {
                o.get("value")
                    .cloned()
                    .ok_or_else(|| invalid("missing patch value"))
            };
            Ok(match name.as_str() {
                "remove" => PatchOp::Remove { path },
                "replace" => PatchOp::Replace {
                    path,
                    value: data()?,
                },
                "add" => PatchOp::Add {
                    path,
                    value: data()?,
                },
                "change" => PatchOp::Change {
                    path,
                    value: String::from_value(data()?).map_err(error)?,
                },
                _ => return Err(invalid("unknown patch op")),
            })
        })
        .collect()
}

fn rows(response: Value, one: bool, typed: bool, ctx: &mut Context) -> JsResult<JsValue> {
    let response = match response {
        Value::Array(a) if one => {
            let mut rows = a.into_vec();
            if rows.len() > 1 {
                return Err(error("expected a single record").into());
            }
            rows.pop().unwrap_or(Value::None)
        }
        other => other,
    };
    value::output(response, typed, ctx)
}

fn run(scope: Scope, sql: &'static str, params: Object, ctx: &mut Context) -> JsPromise {
    JsPromise::from_async_fn(
        async move |ctx| {
            let mut items = scope.query("relate", sql, params).await?;
            let result = items
                .pop()
                .ok_or_else(|| error("missing statement result"))?;
            value::output(result, scope.typed_results, &mut ctx.borrow_mut())
        },
        ctx,
    )
}

fn write(
    this: &JsValue,
    args: &[JsValue],
    modifier: &'static str,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    prepare_promise(ctx, |ctx| {
        let obj = this
            .as_object()
            .ok_or_else(|| invalid("expected database write"))?;
        let (scope, target, op) = {
            let w = obj
                .downcast_ref::<Write>()
                .ok_or_else(|| invalid("expected database write"))?;
            (w.scope.clone(), w.target.clone(), w.operation)
        };
        scope.require(ctx, "write")?;
        let data = value::input(args.get_or_undefined(0), ctx)?;
        let one = single(&target) || matches!(op, Operation::Create);
        let resource = resource(target)?;
        let mut data = data;
        let patch = if modifier == "PATCH" {
            patches(std::mem::take(&mut data))?
        } else {
            Vec::new()
        };
        Ok(JsPromise::from_async_fn(
            async move |ctx| {
                let lease = scope.lease().await?;
                let tx = lease.transaction();
                macro_rules! call {
                    ($method:ident) => {
                        match tx {
                            Some(tx) => tx.$method::<Value>(resource),
                            None => lease.client().$method::<Value>(resource),
                        }
                    };
                }
                let operation = match op {
                    Operation::Create => "create",
                    Operation::Insert => "insert",
                    Operation::Update => "update",
                    Operation::Upsert => "upsert",
                };
                let db = scope.measured(operation);
                let response = match (op, modifier) {
                    (Operation::Create, "execute") => db.request(call!(create)).await,
                    (Operation::Insert, "execute") => db.request(call!(insert)).await,
                    (Operation::Update, "execute") => db.request(call!(update)).await,
                    (Operation::Upsert, "execute") => db.request(call!(upsert)).await,
                    (Operation::Create, "CONTENT") => db.request(call!(create).content(data)).await,
                    (Operation::Insert, "CONTENT") => db.request(call!(insert).content(data)).await,
                    (Operation::Insert, "RELATION") => {
                        db.request(call!(insert).relation(data)).await
                    }
                    (Operation::Update, "CONTENT") => db.request(call!(update).content(data)).await,
                    (Operation::Update, "MERGE") => db.request(call!(update).merge(data)).await,
                    (Operation::Update, "PATCH") => db.request(call!(update).patch(patch)).await,
                    (Operation::Upsert, "CONTENT") => db.request(call!(upsert).content(data)).await,
                    (Operation::Upsert, "MERGE") => db.request(call!(upsert).merge(data)).await,
                    (Operation::Upsert, "PATCH") => db.request(call!(upsert).patch(patch)).await,
                    _ => return Err(invalid("unsupported write modifier")),
                }
                .map_err(error)?;
                rows(response, one, scope.typed_results, &mut ctx.borrow_mut())
            },
            ctx,
        ))
    })
}
impl Class for Write {
    const NAME: &'static str = "DatabaseWrite";
    fn init(c: &mut ClassBuilder<'_>) -> JsResult<()> {
        for (name, modifier) in [
            ("execute", "execute"),
            ("content", "CONTENT"),
            ("merge", "MERGE"),
            ("patch", "PATCH"),
            ("relation", "RELATION"),
        ] {
            c.method(
                js_string!(name),
                1,
                NativeFunction::from_copy_closure(move |t, a, c| write(t, a, modifier, c)),
            );
        }
        Ok(())
    }
    fn data_constructor(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<Self> {
        Err(invalid("use a database write builder"))
    }
}

pub(super) fn methods(c: &mut ClassBuilder<'_>) {
    for (name, op) in [
        ("create", Operation::Create),
        ("insert", Operation::Insert),
        ("update", Operation::Update),
        ("upsert", Operation::Upsert),
    ] {
        c.method(
            js_string!(name),
            1,
            NativeFunction::from_copy_closure(move |t, a, c| builder(t, a, op, c)),
        );
    }
    for (name, delete) in [("select", false), ("delete", true)] {
        c.method(
            js_string!(name),
            1,
            NativeFunction::from_copy_closure(move |t, a, c| {
                prepare_promise(c, |c| {
                    let scope = scope(t)?;
                    scope.require(c, if delete { "write" } else { "read" })?;
                    let target = resource(target(a.get_or_undefined(0), c)?)?;
                    let one = target.is_single_recordid();
                    Ok(JsPromise::from_async_fn(
                        async move |ctx| {
                            let lease = scope.lease().await?;
                            let request = scope.metrics.start(name);
                            let result = if delete {
                                let query = match lease.transaction() {
                                    Some(tx) => tx.delete::<Value>(target),
                                    None => lease.client().delete::<Value>(target),
                                };
                                scope.db.request(query).await
                            } else {
                                let query = match lease.transaction() {
                                    Some(tx) => tx.select::<Value>(target),
                                    None => lease.client().select::<Value>(target),
                                };
                                scope.db.request(query).await
                            };
                            let result = request.finish(result).map_err(error)?;
                            rows(result, one, scope.typed_results, &mut ctx.borrow_mut())
                        },
                        c,
                    ))
                })
            }),
        );
    }
    c.method(
        js_string!("relate"),
        4,
        NativeFunction::from_fn_ptr(|t, a, c| {
            prepare_promise(c, |c| {
                let scope = scope(t)?;
                scope.require(c, "write")?;
                let mut params = Object::new();
                for (i, key) in [(0, "source"), (2, "destination")] {
                    let v = value::input(a.get_or_undefined(i), c)?;
                    if !matches!(v, Value::RecordId(_)) {
                        return Err(invalid("edge endpoints must be record IDs"));
                    }
                    params.insert(key, v);
                }
                params.insert("edge", target(a.get_or_undefined(1), c)?);
                params.insert("data", value::options(a.get_or_undefined(3), c)?);
                Ok(run(
                    scope,
                    "RELATE ONLY $source->$edge->$destination CONTENT $data",
                    params,
                    c,
                ))
            })
        }),
    );
}
