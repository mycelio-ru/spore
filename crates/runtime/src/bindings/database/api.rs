use super::*;
use database::surrealdb::method::{Api, ApiMethod};
use database::surrealdb::types::SurrealValue;

#[derive(Trace, Finalize, JsData)]
pub(super) struct Endpoint {
    #[unsafe_ignore_trace]
    scope: Scope,
    prefix: String,
    #[unsafe_ignore_trace]
    headers: Object,
}

pub(super) fn methods(c: &mut ClassBuilder<'_>) {
    c.method(
        js_string!("api"),
        0,
        NativeFunction::from_fn_ptr(|t, a, c| {
            let prefix = if a.get_or_undefined(0).is_undefined() {
                String::new()
            } else {
                string(&a[0])?
            };
            Ok(Endpoint::from_data(
                Endpoint {
                    scope: scope(t)?,
                    prefix,
                    headers: value::options(a.get_or_undefined(1), c)?,
                },
                c,
            )?
            .into())
        }),
    );
}

struct Request {
    method: ApiMethod,
    path: String,
    prefix: String,
    headers: Object,
    query: Object,
    body: Value,
    value_only: bool,
}
impl Request {
    async fn send(self, db: MeasuredClient<'_>, api: Api<'_, Any>) -> anyhow::Result<Value> {
        let mut op = api.prefix(self.prefix).invoke(self.method, self.path);
        for (k, v) in self.headers {
            op = op.header(k, String::from_value(v)?);
        }
        for (k, v) in self.query {
            op = op.query(k, String::from_value(v)?);
        }
        let op = op.body(self.body);
        if self.value_only {
            return Ok(db.request(op.value::<Value>()).await?);
        }
        let reply = db.request(op).await?;
        let mut o = Object::new();
        o.insert("body", reply.body);
        o.insert("status", i64::from(reply.status));
        o.insert("headers", reply.headers);
        Ok(Value::Object(o))
    }
}
impl Class for Endpoint {
    const NAME: &'static str = "DatabaseApi";
    fn init(c: &mut ClassBuilder<'_>) -> JsResult<()> {
        for name in ["get", "post", "put", "patch", "delete", "trace", "invoke"] {
            c.method(
                js_string!(name),
                if name == "invoke" { 2 } else { 1 },
                NativeFunction::from_copy_closure(move |t, a, c| {
                    prepare_promise(c, |c| {
                        let (scope, prefix, mut headers) = t
                            .as_object()
                            .and_then(|o| {
                                o.downcast_ref::<Endpoint>()
                                    .map(|e| (e.scope.clone(), e.prefix.clone(), e.headers.clone()))
                            })
                            .ok_or_else(|| invalid("expected database API"))?;
                        scope.require(c, "manage")?;
                        let (verb, a) = if name == "invoke" {
                            (string(a.get_or_undefined(0))?.to_ascii_lowercase(), &a[1..])
                        } else {
                            (name.to_owned(), a)
                        };
                        let method = match verb.as_str() {
                            "get" => ApiMethod::Get,
                            "post" => ApiMethod::Post,
                            "put" => ApiMethod::Put,
                            "patch" => ApiMethod::Patch,
                            "delete" => ApiMethod::Delete,
                            "trace" => ApiMethod::Trace,
                            _ => return Err(invalid("unsupported API method")),
                        };
                        let path = string(a.get_or_undefined(0))?;
                        let mut options = value::options(a.get_or_undefined(1), c)?;
                        if let Some(value) = options.remove("headers") {
                            for (name, val) in Object::from_value(value).map_err(error)? {
                                headers.insert(name, val);
                            }
                        }
                        let query = Object::from_value(
                            options
                                .remove("query")
                                .unwrap_or_else(|| Object::new().into_value()),
                        )
                        .map_err(error)?;
                        let req = Request {
                            method,
                            path,
                            prefix,
                            headers,
                            query,
                            body: options.remove("body").unwrap_or(Value::None),
                            value_only: options
                                .remove("valueOnly")
                                .map(bool::from_value)
                                .transpose()
                                .map_err(error)?
                                .unwrap_or(false),
                        };
                        Ok(JsPromise::from_async_fn(
                            async move |ctx| {
                                let lease = scope.lease().await?;
                                let api = match lease.transaction() {
                                    Some(tx) => tx.api(),
                                    None => lease.client().api(),
                                };
                                let client = scope.measured(match name {
                                    "get" => "api.get",
                                    "post" => "api.post",
                                    "put" => "api.put",
                                    "patch" => "api.patch",
                                    "trace" => "api.trace",
                                    "delete" => "api.delete",
                                    _ => "api.invoke",
                                });
                                let result = req.send(client, api).await;
                                value::output(result.map_err(error)?, true, &mut ctx.borrow_mut())
                            },
                            c,
                        ))
                    })
                }),
            );
        }
        Ok(())
    }
    fn data_constructor(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<Self> {
        Err(invalid("use db.api()"))
    }
}
