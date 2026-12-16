use super::*;
use crate::metrics::family::{Series, Stored};
use boa_engine::{JsBigInt, object::ObjectInitializer};
use prometheus::{
    core::{AtomicI64, GenericLocalCounter},
    local::{LocalCounter, LocalHistogram, LocalIntCounter},
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::{Duration, Instant},
};

// Keep only unpublished changes alive across JS garbage collection.
#[derive(Default)]
pub(crate) struct Pending(RefCell<HashMap<*const Buffer, Rc<Buffer>>>);

impl Pending {
    pub(crate) fn finish(&self, publish: bool) {
        for (_, buffer) in self.0.borrow_mut().drain() {
            buffer.drain(publish);
        }
    }
}

enum Value {
    Float(LocalCounter),
    Signed(GenericLocalCounter<AtomicI64>),
    Unsigned(LocalIntCounter),
    Histogram(LocalHistogram),
}

pub(super) struct Buffer {
    pub(super) series: Arc<Series>,
    value: Value,
    interval: Option<Duration>,
    last_flush: Cell<Instant>,
    dirty: Cell<bool>,
}

impl Buffer {
    fn new(series: Arc<Series>, interval: Option<Duration>) -> JsResult<Rc<Self>> {
        let value = match &*series {
            Series::Counter(m) => Value::Float(m.local()),
            Series::IntCounter(m) => Value::Unsigned(m.local()),
            Series::SignedCounter(m) => Value::Signed(m.local()),
            Series::Histogram(m) => Value::Histogram(m.local()),
            _ => return Err(invalid("expected a counter or histogram")),
        };
        Ok(Rc::new(Self {
            value,
            series,
            interval,
            last_flush: Cell::new(Instant::now()),
            dirty: Cell::new(false),
        }))
    }

    fn drain(&self, publish: bool) {
        match (&self.value, publish) {
            (Value::Float(m), true) => m.flush(),
            (Value::Signed(m), true) => m.flush(),
            (Value::Unsigned(m), true) => m.flush(),
            (Value::Histogram(m), true) => m.flush(),
            (Value::Float(m), false) => m.reset(),
            (Value::Signed(m), false) => m.reset(),
            (Value::Unsigned(m), false) => m.reset(),
            (Value::Histogram(m), false) => m.clear(),
        }
        self.dirty.set(false);
        if self.interval.is_some() {
            self.last_flush.set(Instant::now());
        }
    }

    fn finish(self: &Rc<Self>, publish: bool, ctx: &Context) {
        if self.dirty.get() {
            ctx.get_data::<Pending>()
                .unwrap()
                .0
                .borrow_mut()
                .remove(&Rc::as_ptr(self));
        }
        self.drain(publish);
    }

    fn changed(self: &Rc<Self>, ctx: &Context) {
        if self
            .interval
            .is_some_and(|delay| self.last_flush.get().elapsed() >= delay)
        {
            self.finish(true, ctx);
        } else if !self.dirty.replace(true) {
            ctx.get_data::<Pending>()
                .unwrap()
                .0
                .borrow_mut()
                .insert(Rc::as_ptr(self), self.clone());
        }
    }

    pub(super) fn observe(self: &Rc<Self>, seconds: f64, ctx: &Context) -> JsResult<()> {
        let Value::Histogram(m) = &self.value else {
            return Err(invalid("expected a local histogram"));
        };
        m.observe(seconds);
        self.changed(ctx);
        Ok(())
    }

    fn operate(self: &Rc<Self>, method: &str, arg: &JsValue, ctx: &Context) -> JsResult<JsValue> {
        match method {
            "flush" => self.finish(true, ctx),
            "reset" | "clear" => self.finish(false, ctx),
            "observe" => self.observe(handle::number(arg)?, ctx)?,
            "inc" | "incBy" => {
                match &self.value {
                    Value::Float(m) => {
                        let n = if method == "inc" {
                            1.0
                        } else {
                            handle::number(arg)?
                        };
                        if !(n >= 0.0) {
                            return Err(range("counter increment must be nonnegative"));
                        }
                        m.inc_by(n);
                    }
                    Value::Signed(m) => {
                        let n = if method == "inc" {
                            1
                        } else {
                            handle::signed(arg)?
                        };
                        if n < 0 || m.get().checked_add(n).is_none() {
                            return Err(range("local increment exceeds i64 range"));
                        }
                        m.inc_by(n);
                    }
                    Value::Unsigned(m) => {
                        let n = if method == "inc" {
                            1
                        } else {
                            handle::unsigned(arg)?
                        };
                        if m.get().checked_add(n).is_none() {
                            return Err(range("local increment exceeds u64 range"));
                        }
                        m.inc_by(n);
                    }
                    _ => return Err(invalid("expected a local counter")),
                }
                self.changed(ctx);
            }
            _ => {
                return match (&self.value, method) {
                    (Value::Float(m), "get") => Ok(m.get().into()),
                    (Value::Signed(m), "get") => Ok(JsBigInt::from(m.get()).into()),
                    (Value::Unsigned(m), "get") => Ok(JsBigInt::from(m.get()).into()),
                    (Value::Histogram(m), "getSampleCount") => {
                        Ok(JsBigInt::from(m.get_sample_count()).into())
                    }
                    (Value::Histogram(m), "getSampleSum") => Ok(m.get_sample_sum().into()),
                    _ => Err(invalid("invalid local metric operation")),
                };
            }
        }
        Ok(JsValue::undefined())
    }
}

#[derive(Trace, Finalize, JsData)]
struct Scalar(#[unsafe_ignore_trace] Rc<Buffer>);

pub(super) fn buffer(this: &JsValue) -> Option<Rc<Buffer>> {
    this.as_object()?
        .downcast_ref::<Scalar>()
        .map(|s| s.0.clone())
}

fn scalar(buffer: Rc<Buffer>, ctx: &mut Context) -> JsValue {
    let histogram = matches!(buffer.value, Value::Histogram(_));
    let mut object = ObjectInitializer::with_native_data(Scalar(buffer), ctx);
    let methods = if histogram {
        &[
            "observe",
            "getSampleCount",
            "getSampleSum",
            "clear",
            "flush",
        ][..]
    } else {
        &["inc", "incBy", "get", "reset", "flush"]
    };
    for &method in methods {
        object.function(
            NativeFunction::from_copy_closure(move |this, args, ctx| {
                self::buffer(this)
                    .ok_or_else(|| invalid("expected a local metric"))?
                    .operate(method, args.get_or_undefined(0), ctx)
            }),
            js_string!(method),
            usize::from(matches!(method, "observe" | "incBy")),
        );
    }
    if histogram {
        timer::methods(&mut object);
    }
    object.build().into()
}

struct Vector {
    family: Stored,
    interval: Option<Duration>,
    children: RefCell<BTreeMap<Vec<String>, Rc<Buffer>>>,
}

#[derive(Trace, Finalize, JsData)]
struct LocalVector(#[unsafe_ignore_trace] Rc<Vector>);

pub(super) fn create(
    family: Stored,
    series: Option<Arc<Series>>,
    options: &JsValue,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let interval = if options.is_undefined() {
        None
    } else {
        let value = options_object(options)?.get(js_string!("flushIntervalMs"), ctx)?;
        if value.is_undefined() {
            None
        } else {
            let n = handle::number(&value)?;
            if n.fract() != 0.0 || !(1.0..=9_007_199_254_740_991.0).contains(&n) {
                return Err(range("flushIntervalMs must be a positive safe integer"));
            }
            Some(Duration::from_millis(n as u64))
        }
    };
    if let Some(series) = series {
        return Ok(scalar(Buffer::new(series, interval)?, ctx));
    }
    if matches!(
        family.0.definition.kind,
        Kind::Gauge | Kind::IntGauge | Kind::UnsignedGauge
    ) {
        return Err(invalid("expected a counter or histogram"));
    }
    let vector = Rc::new(Vector {
        family,
        interval,
        children: RefCell::default(),
    });
    let mut object = ObjectInitializer::with_native_data(LocalVector(vector), ctx);
    for method in ["labels", "remove", "flush"] {
        object.function(
            NativeFunction::from_copy_closure(move |this, args, ctx| {
                let vector = this
                    .as_object()
                    .and_then(|o| o.downcast_ref::<LocalVector>().map(|v| v.0.clone()))
                    .ok_or_else(|| invalid("expected a local vector"))?;
                if method == "flush" {
                    for buffer in vector.children.borrow().values() {
                        buffer.finish(true, ctx);
                    }
                    return Ok(JsValue::undefined());
                }
                let family = &vector.family.0;
                let labels =
                    handle::values(&family.definition.labels, args.get_or_undefined(0), ctx)?;
                let mut children = vector.children.borrow_mut();
                if method == "remove" {
                    family.remove(&labels).map_err(|e| error(method, e))?;
                    if let Some(buffer) = children.remove(&labels) {
                        buffer.finish(false, ctx);
                    }
                    return Ok(JsValue::undefined());
                }
                let series = family.child(&labels).map_err(|e| error(method, e))?;
                if let Some(existing) = children.get(&labels) {
                    if Arc::ptr_eq(&series, &existing.series) {
                        return Ok(scalar(existing.clone(), ctx));
                    }
                }
                let buffer = Buffer::new(series, vector.interval)?;
                children.insert(labels, buffer.clone());
                Ok(scalar(buffer, ctx))
            }),
            js_string!(method),
            usize::from(method != "flush"),
        );
    }
    Ok(object.build().into())
}
