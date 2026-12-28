use super::*;
use crate::metrics::family::{Series, Stored};
use boa_engine::{JsBigInt, object::ObjectInitializer};
use prometheus::core::{Atomic, GenericCounter, GenericGauge, Number};

#[derive(Clone, Trace, Finalize, JsData)]
struct Handle {
    registry: Option<String>,
    #[unsafe_ignore_trace]
    family: Stored,
    #[unsafe_ignore_trace]
    series: Option<Arc<Series>>,
}

fn handle(value: &JsValue) -> JsResult<Handle> {
    value
        .as_object()
        .and_then(|o| {
            o.downcast_ref::<Handle>()
                .map(|handle_data| handle_data.clone())
        })
        .ok_or_else(|| invalid("expected a metric handle"))
}

// Re-registering a shared family elsewhere would expose it through gather().
pub(super) fn check_transfer(
    value: &JsValue,
    destination: Option<&str>,
    ctx: &mut Context,
) -> JsResult<()> {
    let h = handle(value)?;
    if h.registry.as_deref() != destination {
        require(h.registry.as_deref(), "read", ctx)?;
    }
    Ok(())
}

pub(super) fn family(value: &JsValue) -> JsResult<Stored> {
    let handle_data = handle(value)?;
    if handle_data.series.is_some() && !handle_data.family.0.definition.labels.is_empty() {
        return Err(invalid("expected a collector, received a vector child"));
    }
    Ok(handle_data.family.clone())
}

pub(super) fn values(
    names: &[String],
    value: &JsValue,
    ctx: &mut Context,
) -> JsResult<Vec<String>> {
    if value.as_object().is_some_and(|o| o.is_array()) {
        let values_list = array(value, ctx)?;
        if values_list.len() != names.len() {
            return Err(invalid("wrong number of label values"));
        }
        return values_list.iter().map(string).collect();
    }
    let mut map = strings(value, ctx)?;
    if map.len() != names.len() {
        return Err(invalid("wrong number of named labels"));
    }
    names
        .iter()
        .map(|n| {
            map.remove(n)
                .ok_or_else(|| invalid(format!("missing label '{n}'")))
        })
        .collect()
}

fn integer(value: &JsValue) -> JsResult<i128> {
    if let Some(b) = value.as_bigint() {
        return i128::try_from(b.as_inner())
            .map_err(|_| range("integer is outside the metric range"));
    }
    let n = number(value)?;
    if n.fract() != 0.0 || n.abs() > 9_007_199_254_740_991.0 {
        return Err(range("expected a safe integer or bigint"));
    }
    Ok(n as i128)
}
pub(super) fn signed(value: &JsValue) -> JsResult<i64> {
    integer(value)?
        .try_into()
        .map_err(|_| range("expected an i64"))
}
pub(super) fn unsigned(value: &JsValue) -> JsResult<u64> {
    integer(value)?
        .try_into()
        .map_err(|_| range("expected a u64"))
}
pub(super) fn number(value: &JsValue) -> JsResult<f64> {
    value
        .as_number()
        .ok_or_else(|| invalid("expected a number"))
}

fn counter<P: Atomic>(
    metric: &GenericCounter<P>,
    method: &str,
    value: &JsValue,
    parse: fn(&JsValue) -> JsResult<P::T>,
) -> JsResult<()> {
    match method {
        "inc" => metric.inc(),
        "incBy" => {
            let n = parse(value)?;
            if !(n >= P::T::from_i64(0)) {
                return Err(range("counter increment must be nonnegative"));
            }
            metric.inc_by(n);
        }
        "reset" => metric.reset(),
        _ => return Err(invalid("expected a counter operation")),
    }
    Ok(())
}
fn gauge<P: Atomic>(
    metric: &GenericGauge<P>,
    method: &str,
    value: &JsValue,
    parse: fn(&JsValue) -> JsResult<P::T>,
) -> JsResult<()> {
    match method {
        "inc" => metric.inc(),
        "dec" => metric.dec(),
        "set" => metric.set(parse(value)?),
        "add" => metric.add(parse(value)?),
        "sub" => metric.sub(parse(value)?),
        _ => return Err(invalid("expected a gauge operation")),
    }
    Ok(())
}

pub(super) fn collector(
    family: Stored,
    registry: Option<String>,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let series = if family.0.definition.labels.is_empty() {
        Some(family.0.child(&[]).map_err(|e| error("metric", e))?)
    } else {
        None
    };
    Ok(object(
        Handle {
            family,
            series,
            registry,
        },
        true,
        ctx,
    ))
}

fn object(handle_data: Handle, is_collector: bool, ctx: &mut Context) -> JsValue {
    let methods: &[(&str, usize)] = match handle_data.series.as_deref() {
        None => &[("labels", 1), ("remove", 1), ("reset", 0)],
        Some(Series::Histogram(_)) => &[
            ("observe", 1),
            ("getSampleSum", 0),
            ("getSampleCount", 0),
            ("snapshot", 0),
        ],
        Some(Series::Counter(_) | Series::IntCounter(_) | Series::SignedCounter(_)) => &[
            ("inc", 0),
            ("incBy", 1),
            ("get", 0),
            ("reset", 0),
            ("snapshot", 0),
        ],
        _ => &[
            ("set", 1),
            ("add", 1),
            ("sub", 1),
            ("inc", 0),
            ("dec", 0),
            ("get", 0),
            ("snapshot", 0),
        ],
    };
    let can_buffer = matches!(
        handle_data.family.0.definition.kind,
        Kind::Counter | Kind::SignedCounter | Kind::IntCounter | Kind::Histogram
    );
    let is_histogram = matches!(handle_data.series.as_deref(), Some(Series::Histogram(_)));
    let mut obj = ObjectInitializer::with_native_data(handle_data, ctx);
    for &(method, n) in methods {
        obj.function(
            NativeFunction::from_copy_closure(move |this, args, ctx| {
                operate(handle(this)?, method, args.get_or_undefined(0), ctx)
            }),
            js_string!(method),
            n,
        );
    }
    if can_buffer {
        obj.function(
            NativeFunction::from_fn_ptr(|this, args, ctx| {
                let h = handle(this)?;
                require(h.registry.as_deref(), "write", ctx)?;
                local::create(
                    h.family.clone(),
                    h.series.clone(),
                    args.get_or_undefined(0),
                    ctx,
                )
            }),
            js_string!("local"),
            0,
        );
    }
    if is_histogram {
        timer::methods(&mut obj);
    }
    if is_collector {
        obj.function(
            NativeFunction::from_fn_ptr(|this, _, ctx| {
                let family_ref = family(this)?;
                snapshot::descriptors(std::slice::from_ref(&family_ref.0.desc), ctx)
            }),
            js_string!("describe"),
            0,
        );
        obj.function(
            NativeFunction::from_fn_ptr(|this, _, ctx| {
                if let Err(e) = require(handle(this)?.registry.as_deref(), "read", ctx) {
                    return Ok(JsPromise::reject(e, ctx)?.into());
                }
                let family_ref = family(this)?;
                let result = snapshot::families(vec![family_ref.0.snapshot()], ctx)?;
                if let Err(e) = require(handle(this)?.registry.as_deref(), "read", ctx) {
                    return Ok(JsPromise::reject(e, ctx)?.into());
                }
                Ok(JsPromise::resolve(result, ctx)?.into())
            }),
            js_string!("collect"),
            0,
        );
    }
    obj.build().into()
}

fn operate(
    handle_data: Handle,
    method: &str,
    value: &JsValue,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let action = match method {
        "get" | "snapshot" | "getSampleSum" | "getSampleCount" => "read",
        _ => "write",
    };
    require(handle_data.registry.as_deref(), action, ctx)?;
    let family_ref = &handle_data.family.0;
    let Some(series) = handle_data.series.as_deref() else {
        match method {
            "reset" => family_ref.reset(),
            "remove" => family_ref
                .remove(&values(&family_ref.definition.labels, value, ctx)?)
                .map_err(|e| error("remove", e))?,
            "labels" => {
                let child = family_ref
                    .child(&values(&family_ref.definition.labels, value, ctx)?)
                    .map_err(|e| error("labels", e))?;
                return Ok(object(
                    Handle {
                        registry: handle_data.registry.clone(),
                        family: handle_data.family.clone(),
                        series: Some(child),
                    },
                    false,
                    ctx,
                ));
            }
            _ => return Err(invalid("expected a scalar metric")),
        }
        return Ok(JsValue::undefined());
    };
    if method == "snapshot" {
        return snapshot::sample(
            &series.sample(),
            series.integer(),
            family_ref.definition.kind.metric_type(),
            ctx,
        );
    }
    if method == "get" {
        return match series {
            Series::Gauge(metric) => Ok(metric.get().into()),
            Series::Counter(metric) => Ok(metric.get().into()),
            _ => series
                .integer()
                .map(snapshot::integer)
                .ok_or_else(|| invalid("expected a counter or gauge")),
        };
    }
    match series {
        Series::Counter(metric) => counter(metric, method, value, number)?,
        Series::IntCounter(metric) => counter(metric, method, value, unsigned)?,
        Series::SignedCounter(metric) => counter(metric, method, value, signed)?,
        Series::Gauge(metric) => gauge(metric, method, value, number)?,
        Series::IntGauge(metric) => gauge(metric, method, value, signed)?,
        Series::UnsignedGauge(metric) => gauge(metric, method, value, unsigned)?,
        Series::Histogram(metric) => match method {
            "observe" => metric.observe(number(value)?),
            "getSampleCount" => return Ok(JsBigInt::from(metric.get_sample_count()).into()),
            "getSampleSum" => return Ok(metric.get_sample_sum().into()),
            _ => return Err(invalid("expected a histogram operation")),
        },
    }
    Ok(JsValue::undefined())
}

pub(super) fn histogram(this: &JsValue) -> JsResult<prometheus::Histogram> {
    match handle(this)?.series.as_deref() {
        Some(Series::Histogram(h)) => Ok(h.clone()),
        _ => Err(invalid("expected a histogram")),
    }
}
