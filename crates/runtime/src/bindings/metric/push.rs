use super::*;
#[cfg(feature = "metrics-push")]
use spore_http::http::Method;

pub(super) fn methods(class: &mut ClassBuilder<'_>) {
    class.method(js_string!("push"), 1, NativeFunction::from_fn_ptr(push));
    class.static_method(
        js_string!("hostnameGroupingKey"),
        0,
        NativeFunction::from_fn_ptr(hostname),
    );
}

#[cfg(feature = "metrics-push")]
fn hostname(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    #[cfg(unix)]
    let uname = rustix::system::uname();
    #[cfg(unix)]
    let host = uname.nodename().to_str().unwrap_or("unknown");
    #[cfg(not(unix))]
    let host = "unknown";
    Ok(boa_engine::object::ObjectInitializer::new(ctx)
        .property(js_string!("instance"), js_string!(host), Attribute::all())
        .build()
        .into())
}

#[cfg(feature = "metrics-push")]
fn prepare(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsPromise> {
    let (id, registry) = registry(this, "read", ctx)?;
    let catalog = ctx.get_data::<Arc<MetricCatalog>>().unwrap().clone();
    let gateway = catalog
        .gateway
        .clone()
        .ok_or_else(|| error("push", "missing [system.metrics.push]"))?;
    let opts = options_object(args.get_or_undefined(0))?;
    let job = string(&opts.get(js_string!("job"), ctx)?)?;
    let grouping = opts.get(js_string!("grouping"), ctx)?;
    let grouping = if grouping.is_undefined() {
        BTreeMap::new()
    } else {
        strings(&grouping, ctx)?
    };
    let destination = gateway
        .destination(&job, grouping, catalog.id_of(&registry))
        .map_err(|e| error("push", e))?;
    let method = match optional_string(&opts, "mode", ctx)?.as_deref() {
        None | Some("replace") => Method::PUT,
        Some("add") => Method::POST,
        _ => return Err(invalid("push mode must be replace or add")),
    };
    let collectors = opts.get(js_string!("collectors"), ctx)?;
    let families = opts.get(js_string!("families"), ctx)?;
    enum Source {
        Registry,
        Collectors(Vec<JsValue>),
        Families(Vec<crate::metrics::family::Snapshot>),
    }
    let source = match (collectors.is_undefined(), families.is_undefined()) {
        (false, false) => return Err(invalid("choose collectors or families")),
        (false, true) => Source::Collectors(collector::selection(&collectors, ctx)?),
        (true, false) => Source::Families(dto::parse(&families, ctx)?),
        (true, true) if collector::recursive(&registry, ctx) => {
            return Err(invalid("recursive metric collection"));
        }
        (true, true) => Source::Registry,
    };
    let duration = catalog.http.timeout();
    Ok(JsPromise::from_async_fn(
        async move |ctx| {
            let snapshots = match source {
                Source::Families(families) => families,
                Source::Collectors(values) => {
                    collector::selected(&registry, &values, &mut ctx.borrow_mut())?
                }
                Source::Registry => registry
                    .complete(duration)
                    .await
                    .map_err(|e| error("push", e))?,
            };
            let families = snapshots
                .into_iter()
                .map(crate::metrics::family::Snapshot::into_proto)
                .collect();
            require(id.as_deref(), "read", &mut ctx.borrow_mut())?;
            gateway
                .send(destination, method, families)
                .await
                .map_err(|e| error("push", e))?;
            Ok(JsValue::undefined())
        },
        ctx,
    ))
}

#[cfg(feature = "metrics-push")]
fn push(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    match prepare(this, args, ctx) {
        Ok(promise) => Ok(promise.into()),
        Err(e) => Ok(JsPromise::reject(e, ctx)?.into()),
    }
}

#[cfg(not(feature = "metrics-push"))]
fn push(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    Ok(JsPromise::reject(error("push", "requires the metrics-push feature"), ctx)?.into())
}

#[cfg(not(feature = "metrics-push"))]
fn hostname(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    Err(error(
        "hostnameGroupingKey",
        "requires the metrics-push feature",
    ))
}
