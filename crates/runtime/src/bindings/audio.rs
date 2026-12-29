use super::bytes::Bytes;
use crate::Result;
use crate::signal_graph::Signals;
use audio::{AudioInput, AudioOutput, Capture, Device, PcmMode};
use boa_engine::{
    Context, JsArgs, JsData, JsNativeError, JsResult, JsValue, NativeFunction,
    class::Class,
    js_string,
    object::{ObjectInitializer, builtins::JsPromise},
    property::Attribute,
};
use boa_gc::{Finalize, Trace};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{sync::Mutex, task::spawn_blocking};

enum Port {
    Input(AudioInput),
    Output(AudioOutput),
}

struct Session {
    device: Device,
    mode: PcmMode,
    input: bool,
    port: Arc<Mutex<Option<Port>>>,
    closing: AtomicUsize,
    abort: AtomicBool,
}

#[derive(Default)]
struct Sessions(RefCell<BTreeMap<(bool, String), Arc<Session>>>);

#[derive(Trace, Finalize, JsData)]
struct Handle(#[unsafe_ignore_trace] Weak<Session>);

enum Action {
    Open,
    Read,
    Write(Arc<Vec<u8>>),
}

impl Session {
    fn check(&self) -> Result<()> {
        if !(!self.abort.load(Ordering::Acquire) && self.closing.load(Ordering::Acquire) == 0) {
            return Err(crate::Error::AudioClosing);
        }
        Ok(())
    }

    fn perform(
        &self,
        port: &mut Option<Port>,
        action: Action,
    ) -> Result<Option<(Vec<u8>, Capture)>> {
        self.check()?;
        let width = self.mode.frame_bytes()?;
        match action {
            Action::Open => {
                if port.is_some() {
                    return Err(crate::Error::AudioOpen);
                }
                *port = Some(if self.input {
                    if self.mode.channels != 1 {
                        return Err(crate::Error::Mono);
                    }
                    let mut input = AudioInput::open(&self.device, self.mode)?;
                    input.start()?;
                    Port::Input(input)
                } else {
                    Port::Output(AudioOutput::open(&self.device, self.mode)?)
                });
            }
            Action::Read => {
                let Some(Port::Input(input)) = port else {
                    return Err(crate::Error::AudioInput);
                };
                let mut bytes = vec![0; input.period_frames().min(4096) * width];
                loop {
                    self.check()?;
                    if let Some(capture) = input.read(&mut bytes)? {
                        bytes.truncate(capture.frames * width);
                        return Ok(Some((bytes, capture)));
                    }
                }
            }
            Action::Write(data) => {
                let Some(Port::Output(output)) = port else {
                    return Err(crate::Error::AudioOutput);
                };
                let mut bytes = data.as_slice();
                loop {
                    self.check()?;
                    let n = output.write(bytes)?;
                    bytes = &bytes[n * width..];
                    if bytes.is_empty() {
                        break;
                    }
                }
            }
        }
        Ok(None)
    }

    async fn release(self: Arc<Self>) -> Result<()> {
        let mut port = self.port.clone().lock_owned().await;
        if port.is_some() {
            spawn_blocking(move || -> Result<()> {
                if let Some(Port::Output(mut output)) = port.take() {
                    while !self.abort.load(Ordering::Acquire) && !output.drain()? {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                }
                Ok(())
            })
            .await??;
        }
        Ok(())
    }
}

fn operation(
    this: &JsValue,
    action: Option<JsResult<Action>>,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let session = this
        .as_object()
        .and_then(|o| o.downcast_ref::<Handle>().and_then(|h| h.0.upgrade()))
        .ok_or_else(|| JsNativeError::typ().with_message("expected audio handle"))?;
    let task = if let Some(action) = action {
        let request = action.and_then(|action| {
            session.check().map_err(super::signal::error)?;
            let port = session
                .port
                .clone()
                .try_lock_owned()
                .map_err(|_| JsNativeError::error().with_message("audio operation pending"))?;
            Ok((port, action))
        });
        let (mut port, action) = match request {
            Ok(request) => request,
            Err(e) => return Ok(JsPromise::from_result(Err::<JsValue, _>(e), ctx)?.into()),
        };
        spawn_blocking(move || session.perform(&mut port, action))
    } else {
        // Interrupt a pending transfer even if JS drops the close promise.
        session.closing.fetch_add(1, Ordering::AcqRel);
        tokio::spawn(async move {
            let result = session.clone().release().await;
            session.closing.fetch_sub(1, Ordering::AcqRel);
            result.map(|_| None)
        })
    };
    Ok(JsPromise::from_async_fn(
        async move |ctx| {
            let Some((bytes, capture)) = task
                .await
                .map_err(super::signal::error)?
                .map_err(super::signal::error)?
            else {
                return Ok(JsValue::undefined());
            };
            let data = Bytes::from_data(bytes.into(), &mut ctx.borrow_mut())?;
            Ok(ObjectInitializer::new(&mut ctx.borrow_mut())
                .property(js_string!("data"), data, Attribute::ENUMERABLE)
                .property(js_string!("frames"), capture.frames, Attribute::ENUMERABLE)
                .property(
                    js_string!("discontinuity"),
                    capture.discontinuity,
                    Attribute::ENUMERABLE,
                )
                .build()
                .into())
        },
        ctx,
    )
    .into())
}

fn get(input: bool, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = super::signal::text(args.get_or_undefined(0))?;
    let signals = ctx.get_data::<Arc<Signals>>().expect("registered signals");
    let (device, mode) = if input {
        signals.audio_input(&id)
    } else {
        signals.audio_output(&id)
    }
    .ok_or_else(|| {
        JsNativeError::reference().with_message(format!("unknown audio device '{id}'"))
    })?;
    let mode = *mode;
    let session = ctx
        .get_data::<Sessions>()
        .unwrap()
        .0
        .borrow_mut()
        .entry((input, id))
        .or_insert_with(|| {
            Arc::new(Session {
                device: device.clone(),
                mode,
                input,
                port: Arc::default(),
                closing: AtomicUsize::new(0),
                abort: AtomicBool::new(false),
            })
        })
        .clone();
    let mut handle = ObjectInitializer::with_native_data(Handle(Arc::downgrade(&session)), ctx);
    handle
        .property(
            js_string!("format"),
            js_string!(format!("{:?}", mode.format)),
            Attribute::ENUMERABLE,
        )
        .property(
            js_string!("sampleRateHz"),
            mode.sample_rate_hz,
            Attribute::ENUMERABLE,
        )
        .property(js_string!("channels"), mode.channels, Attribute::ENUMERABLE)
        .function(
            NativeFunction::from_fn_ptr(|t, _, c| operation(t, Some(Ok(Action::Open)), c)),
            js_string!("open"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(|t, _, c| operation(t, None, c)),
            js_string!("close"),
            0,
        );
    if input {
        handle.function(
            NativeFunction::from_fn_ptr(|t, _, c| operation(t, Some(Ok(Action::Read)), c)),
            js_string!("read"),
            0,
        );
    } else {
        handle.function(
            NativeFunction::from_fn_ptr(|t, args, c| {
                let action = Bytes::from_value(args.get_or_undefined(0))
                    .map(|data| Action::Write(data.0.clone()));
                operation(t, Some(action), c)
            }),
            js_string!("write"),
            1,
        );
    }
    Ok(handle.build().into())
}

pub(super) fn register(ctx: &mut Context) -> JsResult<()> {
    ctx.insert_data(Sessions::default());
    for (name, getter) in [
        (
            js_string!("AudioInput"),
            NativeFunction::from_fn_ptr(|_, a, c| get(true, a, c)),
        ),
        (
            js_string!("AudioOutput"),
            NativeFunction::from_fn_ptr(|_, a, c| get(false, a, c)),
        ),
    ] {
        let obj = ObjectInitializer::new(ctx)
            .function(getter, js_string!("get"), 1)
            .build();
        ctx.register_global_property(name, obj, Attribute::empty())?;
    }
    Ok(())
}

impl Drop for Sessions {
    fn drop(&mut self) {
        // An executor future may be dropped before finish runs.
        for session in self.0.get_mut().values() {
            session.abort.store(true, Ordering::Release);
        }
    }
}

pub(crate) async fn finish(ctx: &mut Context) {
    if let Some(sessions) = ctx.remove_data::<Sessions>() {
        let sessions = sessions.0.take();
        for session in sessions.values() {
            session.abort.store(true, Ordering::Release);
        }
        for session in sessions.into_values() {
            let _ = session.release().await;
        }
    }
}
