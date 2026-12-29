use super::*;
use database::surrealdb::method::{Query, RawResult};

#[derive(Trace, Finalize, JsData)]
pub(super) struct Raw(#[unsafe_ignore_trace] RawResult);
impl Class for Raw {
    const NAME: &'static str = "DatabaseRawResult";
    fn init(c: &mut ClassBuilder<'_>) -> JsResult<()> {
        for name in ["get", "opt", "vec", "arrayLength"] {
            c.method(
                js_string!(name),
                0,
                NativeFunction::from_copy_closure(move |t, _, c| {
                    let obj = t
                        .as_object()
                        .ok_or_else(|| invalid("expected raw result"))?;
                    let raw = obj
                        .downcast_ref::<Raw>()
                        .ok_or_else(|| invalid("expected raw result"))?;
                    let result = match name {
                        "get" => raw.0.get::<Value>().map_err(error)?,
                        "opt" => raw.0.opt::<Value>().map_err(error)?.unwrap_or(Value::None),
                        "vec" => Value::Array(raw.0.vec::<Value>().map_err(error)?.into()),
                        _ => {
                            return Ok(raw
                                .0
                                .array_len()
                                .map_or_else(JsValue::undefined, JsValue::from));
                        }
                    };
                    value::output(result, true, c)
                }),
            );
        }
        Ok(())
    }
    fn data_constructor(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<Self> {
        Err(invalid("use db.selectRaw()"))
    }
}
async fn stats(scope: &Scope, query: Query<'_, Any>) -> crate::Result<Value> {
    let request = scope.metrics.start("queryStats");
    let mut response = match scope.db.request(query.with_stats()).await {
        Ok(r) => r,
        Err(e) => return request.finish(Err(e)),
    };
    let mut failed = false;
    let mut results = Array::with_capacity(response.num_statements());
    for i in 0..response.num_statements() {
        let Some((stats, value)) = response.take::<Value>(i) else {
            return request.finish(Err(crate::Error::MissingStatement(format!(
                "missing statement {i}"
            ))));
        };
        scope.metrics.statement(stats.execution_time);
        failed |= value.is_err();
        let mut row = Object::new();
        row.insert(
            "executionTimeMs",
            stats.execution_time.map(|t| t.as_secs_f64() * 1000.0),
        );
        match value {
            Ok(v) => row.insert("value", v),
            Err(e) => row.insert("error", e.to_string()),
        };
        results.push(Value::Object(row));
    }
    request.end(if failed { "statement_error" } else { "ok" });
    Ok(Value::Array(results))
}
pub(super) fn methods(c: &mut ClassBuilder<'_>) {
    c.method(
        js_string!("selectRaw"),
        1,
        NativeFunction::from_fn_ptr(|t, a, c| {
            prepare_promise(c, |c| {
                let scope = session::session(t)?;
                scope.require(c, "read")?;
                let target = records::resource(records::target(a.get_or_undefined(0), c)?)?;
                Ok(JsPromise::from_async_fn(
                    async move |ctx| {
                        let lease = scope.lease().await?;
                        let request = scope.metrics.start("selectRaw");
                        let result = request
                            .finish(scope.db.request(lease.client().select_raw(target)).await)
                            .map_err(error)?;
                        Ok(Raw::from_data(Raw(result), &mut ctx.borrow_mut())?.into())
                    },
                    c,
                ))
            })
        }),
    );
    query_stats(c);
}
pub(super) fn query_stats(c: &mut ClassBuilder<'_>) {
    c.method(
        js_string!("queryStats"),
        1,
        NativeFunction::from_fn_ptr(|t, a, c| {
            prepare_promise(c, |c| {
                let scope = scope(t)?;
                scope.require(c, "manage")?;
                let sql = string(a.get_or_undefined(0))?;
                let params = value::options(a.get_or_undefined(1), c)?;
                Ok(JsPromise::from_async_fn(
                    async move |ctx| {
                        let lease = scope.lease().await?;
                        let result = stats(&scope, lease.query(&sql, params)).await;
                        value::output(
                            result.map_err(error)?,
                            scope.typed_results,
                            &mut ctx.borrow_mut(),
                        )
                    },
                    c,
                ))
            })
        }),
    );
}
