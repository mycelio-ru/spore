use super::*;
use crate::metrics::family::Series;
use boa_engine::object::ObjectInitializer;
use prometheus::HistogramTimer;
use std::{cell::RefCell, rc::Rc};

pub(super) const COARSE: bool = cfg!(all(feature = "coarse-timer", target_os = "linux"));

struct Measurement {
    clock: Option<HistogramTimer>,
    local: Option<Rc<local::Buffer>>,
}

impl Drop for Measurement {
    fn drop(&mut self) {
        // The native timer records on drop; an abandoned JS measurement must not.
        if let Some(clock) = self.clock.take() {
            clock.stop_and_discard();
        }
    }
}

#[derive(Trace, Finalize, JsData)]
struct Timer(#[unsafe_ignore_trace] RefCell<Measurement>);

impl Timer {
    fn start(this: &JsValue, options: &JsValue, ctx: &mut Context) -> JsResult<Self> {
        let local = local::buffer(this);
        let histogram = match &local {
            Some(buffer) => match buffer.series.as_ref() {
                Series::Histogram(h) => h.clone(),
                _ => return Err(invalid("expected a local histogram")),
            },
            None => handle::histogram(this)?,
        };
        let coarse = if options.is_undefined() {
            false
        } else {
            let value = options_object(options)?.get(js_string!("coarse"), ctx)?;
            if value.is_undefined() {
                false
            } else {
                value
                    .as_boolean()
                    .ok_or_else(|| invalid("coarse must be a boolean"))?
            }
        };
        let clock = if coarse {
            #[cfg(all(feature = "coarse-timer", target_os = "linux"))]
            {
                histogram.start_coarse_timer()
            }
            #[cfg(not(all(feature = "coarse-timer", target_os = "linux")))]
            {
                return Err(error("timer", "coarseTimer is unavailable in this build"));
            }
        } else {
            histogram.start_timer()
        };
        Ok(Self(RefCell::new(Measurement {
            clock: Some(clock),
            local,
        })))
    }

    fn finish(&self, record: bool, ctx: &Context) -> JsResult<f64> {
        let mut measurement = self.0.borrow_mut();
        let clock = measurement
            .clock
            .take()
            .ok_or_else(|| invalid("timer already finished"))?;
        if !record {
            return Ok(clock.stop_and_discard());
        }
        if let Some(local) = &measurement.local {
            let seconds = clock.stop_and_discard();
            local.observe(seconds, ctx)?;
            Ok(seconds)
        } else {
            Ok(clock.stop_and_record())
        }
    }
}

pub(super) fn methods(object: &mut ObjectInitializer<'_>) {
    object.function(
        NativeFunction::from_fn_ptr(|this, args, ctx| {
            let timer = Timer::start(this, args.get_or_undefined(0), ctx)?;
            let mut object = ObjectInitializer::with_native_data(timer, ctx);
            for (name, record) in [("stop", true), ("discard", false)] {
                object.function(
                    NativeFunction::from_copy_closure(move |this, _, ctx| {
                        let obj = this
                            .as_object()
                            .ok_or_else(|| invalid("expected a timer"))?;
                        let timer = obj
                            .downcast_ref::<Timer>()
                            .ok_or_else(|| invalid("expected a timer"))?;
                        Ok(timer.finish(record, ctx)?.into())
                    }),
                    js_string!(name),
                    0,
                );
            }
            Ok(object.build().into())
        }),
        js_string!("startTimer"),
        0,
    );
    object.function(
        NativeFunction::from_fn_ptr(|this, args, ctx| {
            let callback = args
                .get_or_undefined(0)
                .as_callable()
                .ok_or_else(|| invalid("time expects a function"))?;
            let timer = Timer::start(this, args.get_or_undefined(1), ctx)?;
            let result = callback.call(&JsValue::undefined(), &[], ctx);
            if let Ok(value) = &result {
                if let Some(promise) = value.as_promise() {
                    let finish = NativeFunction::from_copy_closure_with_captures(
                        |_, _, timer, ctx| {
                            timer.finish(true, ctx)?;
                            Ok(JsValue::undefined())
                        },
                        timer,
                    )
                    .to_js_function(ctx.realm());
                    return Ok(promise.finally(finish, ctx)?.into());
                }
            }
            timer.finish(true, ctx)?;
            result
        }),
        js_string!("time"),
        1,
    );
}
