use super::*;
use crate::metrics::{
    callback::{Callback, Request},
    family::Snapshot,
    wire::Format,
};
use boa_engine::object::{ObjectInitializer, builtins::JsUint8Array};
use prometheus::proto::{self, MetricType};
use std::{cell::RefCell, sync::Weak};
use tokio::{sync::mpsc, time::Instant};

#[derive(Clone, Trace, Finalize, JsData)]
struct Reader {
    #[unsafe_ignore_trace]
    callback: Arc<Callback>,
    function: JsObject,
    pulling: bool,
}

struct Binding {
    reader: Reader,
    destinations: Vec<Weak<MetricRegistry>>,
}

pub(crate) struct Owner {
    sender: mpsc::Sender<Request>,
    bindings: RefCell<BTreeMap<u64, Binding>>,
    active: RefCell<Vec<u64>>,
}

impl Drop for Owner {
    fn drop(&mut self) {
        for (&id, binding) in self.bindings.get_mut().iter() {
            for registry in binding.destinations.iter().filter_map(Weak::upgrade) {
                let _ = registry.detach(id);
            }
        }
    }
}

pub(crate) fn install(ctx: &mut Context) {
    let (sender, receiver) = mpsc::channel::<Request>(1);
    ctx.insert_data(receiver);
    ctx.insert_data(Owner {
        sender,
        bindings: RefCell::default(),
        active: RefCell::default(),
    });
}

fn owner(ctx: &Context) -> &Owner {
    ctx.get_data::<Owner>().expect("metric callback owner")
}
fn reader(this: &JsValue) -> Option<Reader> {
    this.as_object()?
        .downcast_ref::<Reader>()
        .map(|r| r.clone())
}

fn attach(registry: &Arc<MetricRegistry>, reader: Reader, ctx: &Context) -> JsResult<()> {
    registry
        .attach(reader.callback.clone())
        .map_err(|e| error("register", e))?;
    let mut bindings = owner(ctx).bindings.borrow_mut();
    let binding = bindings
        .entry(reader.callback.id)
        .or_insert_with(|| Binding {
            reader,
            destinations: Vec::new(),
        });
    binding.destinations.retain(|d| d.strong_count() > 0);
    binding.destinations.push(Arc::downgrade(registry));
    Ok(())
}

pub(super) fn registration(
    registry: &Arc<MetricRegistry>,
    value: &JsValue,
    add: bool,
    ctx: &Context,
) -> JsResult<bool> {
    let Some(reader) = reader(value) else {
        return Ok(false);
    };
    if add {
        attach(registry, reader, ctx)?;
    } else {
        let id = reader.callback.id;
        registry.detach(id).map_err(|e| error("unregister", e))?;
        let mut bindings = owner(ctx).bindings.borrow_mut();
        if let Some(b) = bindings.get_mut(&id) {
            b.destinations
                .retain(|d| d.upgrade().is_some_and(|r| !Arc::ptr_eq(&r, registry)));
            if b.destinations.is_empty() {
                bindings.remove(&id);
            }
        }
    }
    Ok(true)
}

impl Reader {
    fn invoke(&self, ctx: &mut Context) -> JsResult<Vec<Snapshot>> {
        let id = self.callback.id;
        if owner(ctx).active.borrow().contains(&id) {
            return Err(invalid("recursive metric collection"));
        }
        owner(ctx).active.borrow_mut().push(id);
        let result = (|| {
            let value = self.function.call(&JsValue::undefined(), &[], ctx)?;
            if self.pulling {
                let d = &self.callback.descriptors[0];
                let mut m = proto::Metric::from_label(d.const_label_pairs.clone());
                m.gauge
                    .mut_or_insert_default()
                    .set_value(handle::number(&value)?);
                Ok(vec![Snapshot {
                    name: d.fq_name.clone(),
                    help: d.help.clone(),
                    kind: MetricType::GAUGE,
                    samples: vec![(m, None)],
                }])
            } else {
                let families = dto::parse(&value, ctx)?;
                dto::validate(&families, &self.callback.descriptors, ctx)?;
                Ok(families)
            }
        })();
        owner(ctx).active.borrow_mut().pop();
        result
    }
}

pub(crate) fn respond(request: Request, ctx: &mut Context) {
    if request.reply.is_closed() || Instant::now() >= request.deadline {
        return;
    }
    let reader = owner(ctx)
        .bindings
        .borrow()
        .get(&request.id)
        .map(|b| b.reader.clone());
    let result = reader
        .ok_or_else(|| anyhow::anyhow!("collector owner stopped"))
        .and_then(|r| r.invoke(ctx).map_err(|e| anyhow::anyhow!("{e}")));
    if Instant::now() < request.deadline {
        let _ = request.reply.send(result);
    }
}

fn define(pulling: bool, this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let (id, registry) = registry(this, "write", ctx)?;
    let (descs, function) = if pulling {
        let name = string(args.get_or_undefined(0))?;
        let opts = options_object(args.get_or_undefined(1))?;
        let name = prometheus::Opts::new(name, "gauge")
            .namespace(optional_string(&opts, "namespace", ctx)?.unwrap_or_default())
            .subsystem(optional_string(&opts, "subsystem", ctx)?.unwrap_or_default())
            .fq_name();
        let d = dto::descriptor(&opts, name, ctx)?;
        if !d.variable_labels.is_empty() {
            return Err(invalid("pullingGauge requires a scalar descriptor"));
        }
        (vec![d], args.get_or_undefined(2).clone())
    } else {
        let opts = options_object(args.get_or_undefined(0))?;
        let mut descs = Vec::new();
        let mut batch = Batch::default();
        for v in array(&opts.get(js_string!("descriptors"), ctx)?, ctx)? {
            batch.step(ctx)?;
            let o = options_object(&v)?;
            let name = string(&o.get(js_string!("name"), ctx)?)?;
            descs.push(dto::descriptor(&o, name, ctx)?);
        }
        (descs, opts.get(js_string!("collect"), ctx)?)
    };
    let function = function
        .as_callable()
        .ok_or_else(|| invalid("collector requires a function"))?;
    let cb = Callback::new(descs, owner(ctx).sender.clone()).map_err(|e| error("collector", e))?;
    let data = Reader {
        callback: Arc::new(cb),
        function,
        pulling,
    };
    require(id.as_deref(), "write", ctx)?;
    attach(&registry, data.clone(), ctx)?;
    Ok(ObjectInitializer::with_native_data(data, ctx)
        .function(
            NativeFunction::from_fn_ptr(|this, _, ctx| {
                let r = reader(this).ok_or_else(|| invalid("expected a JS collector"))?;
                snapshot::descriptors(&r.callback.descriptors, ctx)
            }),
            js_string!("describe"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(|this, _, ctx| {
                let r = reader(this).ok_or_else(|| invalid("expected a JS collector"))?;
                let deadline = Instant::now() + timeout(ctx);
                let result = r.invoke(ctx).and_then(|f| {
                    if Instant::now() >= deadline {
                        return Err(error("collect", "collector timed out"));
                    }
                    snapshot::families(f, ctx)
                });
                Ok(JsPromise::from_result(result, ctx)?.into())
            }),
            js_string!("collect"),
            0,
        )
        .build()
        .into())
}

pub(super) fn timeout(ctx: &Context) -> std::time::Duration {
    ctx.get_data::<Arc<MetricCatalog>>().unwrap().http.timeout()
}

pub(super) fn recursive(registry: &MetricRegistry, ctx: &Context) -> bool {
    registry.contains_any(&owner(ctx).active.borrow())
}

pub(super) fn gather(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let (id, registry) = match registry(this, "read", ctx) {
        Ok(pair) => pair,
        Err(e) => return Ok(JsPromise::reject(e, ctx)?.into()),
    };
    if recursive(&registry, ctx) {
        return Ok(JsPromise::reject(invalid("recursive metric collection"), ctx)?.into());
    }
    let duration = timeout(ctx);
    Ok(JsPromise::from_async_fn(
        async move |ctx| {
            let f = registry
                .complete(duration)
                .await
                .map_err(|e| error("gather", e))?;
            let mut ctx = ctx.borrow_mut();
            let families = snapshot::families(f, &mut ctx)?;
            require(id.as_deref(), "read", &mut ctx)?;
            Ok(families)
        },
        ctx,
    )
    .into())
}

#[cfg(feature = "metrics-push")]
pub(super) fn selection(values: &JsValue, ctx: &mut Context) -> JsResult<Vec<JsValue>> {
    let values = array(values, ctx)?;
    for value in &values {
        if let Some(r) = reader(value) {
            if owner(ctx).active.borrow().contains(&r.callback.id) {
                return Err(invalid("recursive metric collection"));
            }
        } else {
            handle::check_transfer(value, None, ctx)?;
            handle::family(value)?;
        }
    }
    Ok(values)
}

#[cfg(feature = "metrics-push")]
pub(super) fn selected(
    registry: &MetricRegistry,
    values: &[JsValue],
    ctx: &mut Context,
) -> JsResult<Vec<Snapshot>> {
    let deadline = Instant::now() + timeout(ctx);
    let mut families = BTreeMap::new();
    let mut descriptors = std::collections::BTreeSet::new();
    let mut dimensions = HashMap::new();
    let mut check = |d: &prometheus::core::Desc| -> JsResult<()> {
        if !descriptors.insert(d.id) {
            return Err(invalid("duplicate collector descriptor"));
        }
        if dimensions
            .insert(d.fq_name.clone(), d.dim_hash)
            .is_some_and(|old| old != d.dim_hash)
        {
            return Err(invalid("incompatible collector descriptors"));
        }
        Ok(())
    };
    for (index, value) in values.iter().enumerate() {
        if index != 0 {
            fiber::pause(ctx)?;
            if Instant::now() >= deadline {
                return Err(error("collectors", "collection timed out"));
            }
        }
        let batch = if let Some(r) = reader(value) {
            for d in &r.callback.descriptors {
                check(d)?;
            }
            r.invoke(ctx)?
        } else {
            handle::check_transfer(value, None, ctx)?;
            let f = handle::family(value)?;
            check(&f.0.desc)?;
            vec![f.0.snapshot()]
        };
        registry
            .merge_batch(&mut families, batch)
            .map_err(|e| error("collectors", e))?;
        if Instant::now() >= deadline {
            return Err(error("collectors", "collection timed out"));
        }
    }
    Ok(families.into_values().collect())
}

fn format(value: &JsValue) -> JsResult<Format> {
    match string(value)?.as_str() {
        "text" => Ok(Format::Text),
        "protobuf" if cfg!(feature = "metrics-protobuf") => Ok(Format::Protobuf),
        "protobuf" => Err(error("protobuf", "unavailable in this build")),
        _ => Err(invalid("expected text or protobuf")),
    }
}

pub(super) fn methods(class: &mut ClassBuilder<'_>) {
    class.method(
        js_string!("pullingGauge"),
        3,
        NativeFunction::from_fn_ptr(|t, a, c| define(true, t, a, c)),
    );
    class.method(
        js_string!("collector"),
        1,
        NativeFunction::from_fn_ptr(|t, a, c| define(false, t, a, c)),
    );
    class.method(
        js_string!("process"),
        0,
        NativeFunction::from_fn_ptr(process),
    );
    class.static_method(
        js_string!("contentType"),
        1,
        NativeFunction::from_fn_ptr(|_, a, _| {
            Ok(js_string!(format(a.get_or_undefined(0))?.content_type()).into())
        }),
    );
    class.static_method(
        js_string!("encode"),
        2,
        NativeFunction::from_fn_ptr(|_, a, ctx| {
            let fmt = format(a.get_or_undefined(1))?;
            let families = dto::parse(a.get_or_undefined(0), ctx)?;
            let bytes = fiber::blocking(ctx, move || {
                fmt.encode(families.into_iter().map(Snapshot::into_proto).collect())
            })?
            .map_err(|e| error("encode", e))?;
            if fmt == Format::Text {
                Ok(js_string!(String::from_utf8(bytes).map_err(|e| error("encode", e))?).into())
            } else {
                Ok(JsUint8Array::from_iter(bytes, ctx)?.into())
            }
        }),
    );
}

#[cfg(all(feature = "process", target_os = "linux"))]
fn process(this: &JsValue, a: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let (id, registry) = registry(this, "write", ctx)?;
    let mut pid = std::process::id() as i32;
    let mut namespace = String::new();
    if !a.get_or_undefined(0).is_undefined() {
        let o = options_object(&a[0])?;
        namespace = optional_string(&o, "namespace", ctx)?.unwrap_or_default();
        let n = o.get(js_string!("pid"), ctx)?;
        if !n.is_undefined() {
            pid = handle::signed(&n)?
                .try_into()
                .map_err(|_| range("invalid PID"))?;
            if pid <= 0 {
                return Err(range("invalid PID"));
            }
        }
    }
    // ProcessCollector constructs descriptors with unwrap internally.
    prometheus::core::Desc::new(
        prometheus::Opts::new("process_threads", "Threads")
            .namespace(&namespace)
            .fq_name(),
        "Threads".into(),
        vec![],
        HashMap::new(),
    )
    .map_err(|e| error("process", e))?;
    registry
        .register(Box::new(
            prometheus::process_collector::ProcessCollector::new(pid, namespace),
        ))
        .map_err(|e| error("process", e))?;
    Ok(JsValue::undefined())
}
#[cfg(not(all(feature = "process", target_os = "linux")))]
fn process(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    Err(error("process", "requires Linux and the process feature"))
}
