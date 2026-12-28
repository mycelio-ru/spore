pub(crate) mod collector;
use super::access;
use crate::executor::fiber::{self, Batch};
mod dto;
mod handle;
mod local;
mod push;
mod timer;
pub(crate) use local::Pending;
mod snapshot;

use crate::metrics::{
    MetricCatalog, MetricRegistry,
    family::{Definition, Kind},
};
use boa_engine::{
    Context, JsArgs, JsData, JsError, JsNativeError, JsObject, JsResult, JsValue, NativeFunction,
    class::{Class, ClassBuilder},
    js_string,
    object::builtins::{JsArray, JsPromise},
    property::{Attribute, PropertyKey},
};
use boa_gc::{Finalize, Trace};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

fn invalid(message: impl Into<String>) -> JsError {
    JsNativeError::typ().with_message(message.into()).into()
}
fn range(message: &str) -> JsError {
    JsNativeError::range()
        .with_message(message.to_owned())
        .into()
}
fn error(op: &str, e: impl std::fmt::Display) -> JsError {
    JsNativeError::error()
        .with_message(format!("{op}: {e}"))
        .into()
}
fn string(value: &JsValue) -> JsResult<String> {
    value
        .as_string()
        .ok_or_else(|| invalid("expected a string"))?
        .to_std_string()
        .map_err(|_| invalid("invalid Unicode string"))
}
fn options_object(value: &JsValue) -> JsResult<JsObject> {
    value
        .as_object()
        .filter(|object| object.is_ordinary() && !object.is_array())
        .ok_or_else(|| invalid("expected an options or labels object"))
}
fn array(value: &JsValue, ctx: &mut Context) -> JsResult<Vec<JsValue>> {
    let a = JsArray::from_object(
        value
            .as_object()
            .ok_or_else(|| invalid("expected an array"))?,
    )?;
    let mut batch = Batch::default();
    (0..a.length(ctx)?)
        .map(|i| {
            batch.step(ctx)?;
            a.get(i, ctx)
        })
        .collect()
}
fn strings(value: &JsValue, ctx: &mut Context) -> JsResult<BTreeMap<String, String>> {
    let object = options_object(value)?;
    let mut labels = BTreeMap::new();
    let mut batch = Batch::default();
    for key in object.own_property_keys(ctx)? {
        batch.step(ctx)?;
        if !object
            .borrow()
            .properties()
            .get(&key)
            .is_some_and(|p| p.enumerable() == Some(true))
        {
            continue;
        }
        let name = match &key {
            PropertyKey::String(s) => s
                .to_std_string()
                .map_err(|_| invalid("invalid label name"))?,
            PropertyKey::Index(i) => i.get().to_string(),
            PropertyKey::Symbol(_) => return Err(invalid("expected a string label name")),
        };
        labels.insert(name, string(&object.get(key, ctx)?)?);
    }
    Ok(labels)
}
fn optional_string(object: &JsObject, key: &str, ctx: &mut Context) -> JsResult<Option<String>> {
    let value = object.get(js_string!(key), ctx)?;
    if value.is_undefined() {
        Ok(None)
    } else {
        string(&value).map(Some)
    }
}
fn constants(object: &JsObject, ctx: &mut Context) -> JsResult<BTreeMap<String, String>> {
    let value = object.get(js_string!("constLabels"), ctx)?;
    if value.is_undefined() {
        Ok(BTreeMap::new())
    } else {
        strings(&value, ctx)
    }
}

#[derive(Trace, Finalize, JsData)]
pub(super) struct Metric {
    id: Option<String>,
    #[unsafe_ignore_trace]
    registry: Arc<MetricRegistry>,
}

fn require(id: Option<&str>, action: &str, ctx: &mut Context) -> JsResult<()> {
    if let Some(id) = id {
        access::enforce(ctx, "metric", id, action)?;
    }
    Ok(())
}

fn registry(
    this: &JsValue,
    action: &str,
    ctx: &mut Context,
) -> JsResult<(Option<String>, Arc<MetricRegistry>)> {
    let (id, registry) = this
        .as_object()
        .and_then(|object| {
            object
                .downcast_ref::<Metric>()
                .map(|r| (r.id.clone(), r.registry.clone()))
        })
        .ok_or_else(|| invalid("expected a Metric registry"))?;
    require(id.as_deref(), action, ctx)?;
    Ok((id, registry))
}

fn get(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = string(args.get_or_undefined(0))?;
    let registry_handle = ctx
        .get_data::<Arc<MetricCatalog>>()
        .expect("registered metric catalog")
        .handle(&id)
        .filter(|_| access::visible(ctx, "metric", &id))
        .ok_or_else(|| {
            JsNativeError::reference().with_message(format!("unknown metrics registry '{id}'"))
        })?;
    Ok(Metric::from_data(
        Metric {
            id: Some(id),
            registry: registry_handle,
        },
        ctx,
    )?
    .into())
}

fn create(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let opts = args.get_or_undefined(0);
    let (prefix, labels) = if opts.is_undefined() {
        (None, HashMap::new())
    } else {
        let object = options_object(opts)?;
        (
            optional_string(&object, "prefix", ctx)?,
            constants(&object, ctx)?.into_iter().collect(),
        )
    };
    let registry_handle = MetricRegistry::new(prefix, labels, false)
        .map_err(|e| error("Metric.createRegistry", e))?;
    Ok(Metric::from_data(
        Metric {
            id: None,
            registry: Arc::new(registry_handle),
        },
        ctx,
    )?
    .into())
}

fn define(method: &str, this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let (id, registry_handle) = registry(this, "write", ctx)?;
    let name = string(args.get_or_undefined(0))?;
    if name.is_empty() {
        return Err(invalid("metric name must be nonempty"));
    }
    let opts = options_object(args.get_or_undefined(1))?;
    let help = string(&opts.get(js_string!("help"), ctx)?)?;
    let value_type = optional_string(&opts, "valueType", ctx)?;
    let kind = match (method, value_type.as_deref()) {
        ("intCounter", None | Some("u64")) | ("counter", Some("u64")) => Kind::IntCounter,
        ("counter", Some("i64")) => Kind::SignedCounter,
        ("counter", None | Some("f64")) => Kind::Counter,
        ("intGauge", None | Some("i64")) | ("gauge", Some("i64")) => Kind::IntGauge,
        ("gauge", Some("u64")) => Kind::UnsignedGauge,
        ("gauge", None | Some("f64")) => Kind::Gauge,
        ("histogram", None) => Kind::Histogram,
        _ => return Err(invalid(format!("{method}: invalid valueType"))),
    };
    let namespace = optional_string(&opts, "namespace", ctx)?.unwrap_or_default();
    let subsystem = optional_string(&opts, "subsystem", ctx)?.unwrap_or_default();
    let name = prometheus::Opts::new(name, &help)
        .namespace(namespace)
        .subsystem(subsystem)
        .fq_name();
    let labels = opts.get(js_string!("labelNames"), ctx)?;
    let labels = if labels.is_undefined() {
        Vec::new()
    } else {
        array(&labels, ctx)?
            .iter()
            .map(string)
            .collect::<JsResult<_>>()?
    };
    let constants = constants(&opts, ctx)?;
    let mut buckets = Vec::new();
    if kind == Kind::Histogram {
        let value = opts.get(js_string!("buckets"), ctx)?;
        buckets = if value.is_undefined() {
            prometheus::DEFAULT_BUCKETS.to_vec()
        } else {
            array(&value, ctx)?
                .iter()
                .map(|n| {
                    n.as_number()
                        .ok_or_else(|| invalid("bucket must be a number"))
                })
                .collect::<JsResult<_>>()?
        };
        validate_buckets(&buckets)?;
    }
    require(id.as_deref(), "write", ctx)?;
    let family = registry_handle
        .define(Definition {
            name,
            help,
            kind,
            labels,
            constants,
            buckets,
        })
        .map_err(|e| error(method, e))?;
    handle::collector(family, id, ctx)
}

fn validate_buckets(buckets: &[f64]) -> JsResult<()> {
    if buckets.is_empty()
        || buckets.iter().any(|b| !b.is_finite())
        || buckets.windows(2).any(|p| p[0] >= p[1])
    {
        return Err(range("expected finite increasing histogram buckets"));
    }
    Ok(())
}

fn buckets(method: &str, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let boundaries = if method == "defaultBuckets" {
        prometheus::DEFAULT_BUCKETS.to_vec()
    } else {
        let start = handle::number(args.get_or_undefined(0))?;
        let step = handle::number(args.get_or_undefined(1))?;
        let count = handle::number(args.get_or_undefined(2))?;
        if !start.is_finite()
            || !step.is_finite()
            || count.fract() != 0.0
            || !(1.0..=65_536.0).contains(&count)
        {
            return Err(range(
                "expected finite bucket parameters and an integer count from 1 to 65536",
            ));
        }
        let bounds = if method == "linearBuckets" {
            prometheus::linear_buckets(start, step, count as usize)
        } else {
            prometheus::exponential_buckets(start, step, count as usize)
        }
        .map_err(|e| range(&e.to_string()))?;
        validate_buckets(&bounds)?;
        bounds
    };
    Ok(JsArray::from_iter(boundaries.into_iter().map(JsValue::from), ctx).into())
}

impl Class for Metric {
    const NAME: &'static str = "Metric";
    const ATTRIBUTES: Attribute = Attribute::empty();

    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        class
            .static_method(js_string!("get"), 1, NativeFunction::from_fn_ptr(get))
            .static_method(
                js_string!("createRegistry"),
                0,
                NativeFunction::from_fn_ptr(create),
            );
        class.static_method(
            js_string!("capabilities"),
            0,
            NativeFunction::from_fn_ptr(|_, _, ctx| {
                Ok(boa_engine::object::ObjectInitializer::new(ctx)
                    .property(
                        js_string!("protobuf"),
                        cfg!(feature = "metrics-protobuf"),
                        Attribute::all(),
                    )
                    .property(
                        js_string!("process"),
                        cfg!(all(feature = "process", target_os = "linux")),
                        Attribute::all(),
                    )
                    .property(
                        js_string!("push"),
                        cfg!(feature = "metrics-push"),
                        Attribute::all(),
                    )
                    .property(js_string!("coarseTimer"), timer::COARSE, Attribute::all())
                    .build()
                    .into())
            }),
        );
        for method in ["defaultBuckets", "linearBuckets", "exponentialBuckets"] {
            class.static_method(
                js_string!(method),
                if method == "defaultBuckets" { 0 } else { 3 },
                NativeFunction::from_copy_closure(move |_, args, ctx| buckets(method, args, ctx)),
            );
        }
        for method in ["counter", "intCounter", "gauge", "intGauge", "histogram"] {
            class.method(
                js_string!(method),
                2,
                NativeFunction::from_copy_closure(move |this, args, ctx| {
                    define(method, this, args, ctx)
                }),
            );
        }
        collector::methods(class);
        push::methods(class);
        for method in ["register", "unregister"] {
            class.method(
                js_string!(method),
                1,
                NativeFunction::from_copy_closure(move |this, args, ctx| {
                    let (destination, registry_handle) = registry(this, "write", ctx)?;
                    if collector::registration(
                        &registry_handle,
                        args.get_or_undefined(0),
                        method == "register",
                        ctx,
                    )? {
                        return Ok(JsValue::undefined());
                    }
                    let source = args.get_or_undefined(0);
                    if method == "register" {
                        handle::check_transfer(source, destination.as_deref(), ctx)?;
                    }
                    let f = handle::family(source)?;
                    if method == "register" {
                        registry_handle.register_application(&f)
                    } else {
                        registry_handle.unregister_application(&f)
                    }
                    .map_err(|e| error(method, e))?;
                    Ok(JsValue::undefined())
                }),
            );
        }
        class.method(
            js_string!("gather"),
            0,
            NativeFunction::from_fn_ptr(collector::gather),
        );
        Ok(())
    }
    fn data_constructor(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<Self> {
        Err(invalid("use Metric.get(id) or Metric.createRegistry()"))
    }
}
