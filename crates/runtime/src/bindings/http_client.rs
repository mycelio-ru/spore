use super::access;
use super::http::{attach_body, header_view, outgoing_body, outgoing_headers};
use crate::http::ReplyBody;
use boa_engine::{
    Context, JsArgs, JsData, JsNativeError, JsObject, JsResult, JsValue, NativeFunction,
    builtins::object::OrdinaryObject,
    class::{Class, ClassBuilder},
    js_string,
    object::builtins::{JsArray, JsPromise},
    property::Attribute,
};
use boa_gc::{Finalize, Trace};
use http::{ClientBody, NamedClient, http::Method};
use std::{collections::BTreeMap, sync::Arc};

pub(crate) type Clients = Arc<BTreeMap<String, Arc<NamedClient>>>;

#[derive(Trace, Finalize, JsData)]
pub(crate) struct HttpClient {
    id: String,
    #[unsafe_ignore_trace]
    client: Arc<NamedClient>,
}

fn get(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id: String = args.get_or_undefined(0).try_js_into(ctx)?;
    let client = ctx
        .get_data::<Clients>()
        .expect("registered clients")
        .get(&id)
        .filter(|_| access::visible(ctx, "http-client", &id))
        .cloned()
        .ok_or_else(|| {
            JsNativeError::reference().with_message(format!("unknown http-client '{id}'"))
        })?;
    Ok(HttpClient::from_data(HttpClient { id, client }, ctx)?.into())
}

fn query(value: JsValue, ctx: &mut Context) -> JsResult<Vec<(String, String)>> {
    if value.is_undefined() {
        return Ok(Vec::new());
    }
    let obj = value.as_object().ok_or_else(|| {
        JsNativeError::typ().with_message("expected query object or array of pairs")
    })?;
    let entries = if obj.is_array() {
        obj
    } else if obj.is_ordinary() {
        OrdinaryObject::entries(&JsValue::undefined(), &[value], ctx)?
            .as_object()
            .expect("Object.entries returns an array")
    } else {
        return Err(JsNativeError::typ()
            .with_message("expected query object or array of pairs")
            .into());
    };
    let entries = JsArray::from_object(entries)?;
    let mut pairs = Vec::new();
    for index in 0..entries.length(ctx)? {
        let pair = entries
            .get(index, ctx)?
            .as_object()
            .ok_or_else(|| JsNativeError::typ().with_message("expected a query pair"))?;
        let pair = JsArray::from_object(pair)?;
        if pair.length(ctx)? != 2 {
            return Err(JsNativeError::typ()
                .with_message("expected a query pair")
                .into());
        }
        pairs.push((
            pair.get(0, ctx)?.try_js_into(ctx)?,
            pair.get(1, ctx)?.try_js_into(ctx)?,
        ));
    }
    Ok(pairs)
}

fn error(e: impl std::fmt::Display) -> JsNativeError {
    JsNativeError::error().with_message(e.to_string())
}

fn transport_error(cause: http::Error) -> JsNativeError {
    use std::error::Error;
    let mut message = cause.to_string();
    let mut source = cause.source();
    while let Some(next) = source {
        message.push_str(": ");
        message.push_str(&next.to_string());
        source = next.source();
    }
    error(message)
}

fn named(this: &JsValue, ctx: &mut Context) -> JsResult<Arc<NamedClient>> {
    let (id, client) = this
        .as_object()
        .and_then(|object| {
            object
                .downcast_ref::<HttpClient>()
                .map(|c| (c.id.clone(), c.client.clone()))
        })
        .ok_or_else(|| JsNativeError::typ().with_message("expected HttpClient"))?;
    access::enforce(ctx, "http-client", &id, "request")?;
    Ok(client)
}

fn prepare(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsPromise> {
    let client = named(this, ctx)?;
    let target: String = args.get_or_undefined(0).try_js_into(ctx)?;
    let options = args.get_or_undefined(1);
    let options = if options.is_undefined() {
        JsObject::with_null_proto()
    } else {
        options
            .as_object()
            .filter(|o| o.is_ordinary() && !o.is_array())
            .ok_or_else(|| JsNativeError::typ().with_message("expected request options object"))?
    };
    let method = options.get(js_string!("method"), ctx)?;
    let method = if method.is_undefined() {
        Method::GET
    } else {
        Method::from_bytes(method.try_js_into::<String>(ctx)?.as_bytes())
            .map_err(|_| JsNativeError::typ().with_message("invalid HTTP method"))?
    };
    let query = query(options.get(js_string!("query"), ctx)?, ctx)?;
    let headers = outgoing_headers(&options, ctx)?;
    let body = outgoing_body(&options, ctx)?;
    Ok(JsPromise::from_async_fn(
        async move |ctx| {
            let body = match body {
                Some((ReplyBody::File(volume, path), ty)) => {
                    let file = tokio::task::spawn_blocking(move || volume.open_read(&path))
                        .await
                        .map_err(error)?
                        .map_err(error)?;
                    Some((ClientBody::from(tokio::fs::File::from_std(file)), ty))
                }
                Some((ReplyBody::Stream(_), _)) => unreachable!("JS request bodies cannot stream"),
                Some((ReplyBody::Bytes(data), ty)) => Some((ClientBody::from(data), ty)),
                None => None,
            };
            let response = client
                .request(method, &target, &query, headers, body)
                .await
                .map_err(transport_error)?;
            let (parts, data) = response.into_parts();
            let ctx = &mut ctx.borrow_mut();
            let obj = JsObject::with_null_proto();
            obj.create_data_property_or_throw(js_string!("status"), parts.status.as_u16(), ctx)?;
            obj.create_data_property_or_throw(js_string!("ok"), parts.status.is_success(), ctx)?;
            obj.create_data_property_or_throw(
                js_string!("headers"),
                header_view(&parts.headers, ctx)?,
                ctx,
            )?;
            attach_body(&obj, data, false, ctx)?;
            Ok(obj.into())
        },
        ctx,
    ))
}

impl Class for HttpClient {
    const NAME: &'static str = "HttpClient";
    const ATTRIBUTES: Attribute = Attribute::empty();

    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        class.static_method(js_string!("get"), 1, NativeFunction::from_fn_ptr(get));
        if class
            .context()
            .has_global_class::<super::websocket::Socket>()
        {
            class.method(
                js_string!("connectWebSocket"),
                1,
                NativeFunction::from_async_fn(async |this, args, ctx| {
                    let client = named(this, &mut ctx.borrow_mut())?;
                    let target: String = args
                        .get_or_undefined(0)
                        .try_js_into(&mut ctx.borrow_mut())?;
                    let owner = super::websocket::owner(&mut ctx.borrow_mut());
                    let session = client
                        .connect_websocket(&target, owner)
                        .await
                        .map_err(transport_error)?;
                    super::websocket::Socket::wrap(session, &mut ctx.borrow_mut())
                }),
            );
        }
        class.method(
            js_string!("request"),
            1,
            NativeFunction::from_fn_ptr(|this, args, ctx| {
                Ok(prepare(this, args, ctx)
                    .or_else(|e| JsPromise::reject(e, ctx))?
                    .into())
            }),
        );
        Ok(())
    }

    fn data_constructor(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<Self> {
        Err(JsNativeError::typ()
            .with_message("use HttpClient.get(id)")
            .into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retained_handle_checks_current_policy_before_use() -> anyhow::Result<()> {
        let access = crate::fixtures::strict(&[], &[])?;
        let ctx = &mut Context::default();
        crate::bindings::errors::register(ctx, false).unwrap();
        ctx.insert_data(crate::bindings::Execution(
            crate::execution::ExecutionContext::root(access.anonymous()),
        ));
        access::register(ctx).unwrap();
        ctx.register_global_class::<crate::bindings::websocket::Socket>()
            .unwrap();
        ctx.register_global_class::<HttpClient>().unwrap();
        // Simulate a handle obtained before the current caller lost access.
        let handle = HttpClient::from_data(
            HttpClient {
                id: "api".into(),
                client: Arc::new(http::ClientOptions::default().build()?),
            },
            ctx,
        )
        .unwrap();
        ctx.register_global_property(js_string!("saved"), handle, Attribute::empty())
            .unwrap();
        let result = ctx
            .eval(boa_engine::Source::from_bytes(
                r#"
            Promise.all(["request", "connectWebSocket"].map(async method => {
                try { await saved[method]("relative"); }
                catch (e) { return e instanceof AccessDeniedError; }
                return false;
            })).then(values => values.every(Boolean))
        "#,
            ))
            .unwrap();
        ctx.run_jobs().unwrap();
        let promise = JsPromise::from_object(result.as_object().unwrap()).unwrap();
        assert!(
            matches!(promise.state(), boa_engine::builtins::promise::PromiseState::Fulfilled(v) if v.as_boolean()==Some(true))
        );
        Ok(())
    }
}
