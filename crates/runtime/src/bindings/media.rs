use super::{grabber, image, recorder};
use crate::Result;
use boa_engine::{
    Context, JsArgs, JsData, JsNativeError, JsResult, JsValue, NativeFunction,
    class::Class,
    js_string,
    object::{ObjectInitializer, builtins::JsPromise},
};
use boa_gc::{Finalize, Trace};
use futures_util::future::join_all;
use media::{Grabber, Interrupt, Recorder, recorder::DEFAULT_FPS};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{Arc, mpsc},
    time::Duration,
};
use tokio::sync::{oneshot, watch};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Kind {
    Capture,
    Publish,
}

type Frame = Arc<::image::Image>;
type Reply = oneshot::Sender<Result<Option<Frame>>>;
enum Command {
    Grab(Reply),
    Record(Frame, Reply),
    Close,
    Abort,
}

pub(super) struct Session {
    kind: Kind,
    tx: mpsc::Sender<Command>,
    interrupt: Interrupt,
    busy: Cell<bool>,
    closing: Cell<bool>,
    finished: watch::Receiver<Option<Result<(), Arc<crate::Error>>>>,
}

impl Session {
    fn start(kind: Kind, url: String, fps: u32) -> Result<Rc<Self>> {
        let interrupt = Interrupt::default();
        let token = interrupt.clone();
        let (tx, rx) = mpsc::channel();
        let (done, finished) = watch::channel(None);
        std::thread::Builder::new()
            .name("spore-media".into())
            .spawn(move || {
                let result = run_worker(rx, url, fps, token);
                done.send_replace(Some(result.map_err(Arc::new)));
            })?;
        Ok(Rc::new(Self {
            kind,
            tx,
            interrupt,
            busy: Cell::new(false),
            closing: Cell::new(false),
            finished,
        }))
    }

    fn finish(&self, abort: bool) {
        if abort || self.kind == Kind::Capture {
            self.interrupt.cancel();
        }
        if !self.closing.replace(true) {
            let _ = self.tx.send(if abort {
                Command::Abort
            } else {
                Command::Close
            });
        }
    }

    async fn wait(&self) -> Result<()> {
        let mut done = self.finished.clone();
        let result = done
            .wait_for(Option::is_some)
            .await?
            .as_ref()
            .unwrap()
            .clone();
        result.map_err(crate::Error::MediaWorker)
    }
}

fn run_worker(rx: mpsc::Receiver<Command>, url: String, fps: u32, token: Interrupt) -> Result<()> {
    let mut grabber = None;
    let mut recorder = None;
    for command in rx {
        match command {
            Command::Grab(reply) => {
                let result = (|| {
                    if grabber.is_none() {
                        grabber = Some(Grabber::connect(&url, &token)?);
                    }
                    Ok(grabber.as_mut().unwrap().grab()?)
                })();
                let _ = reply.send(result);
            }
            Command::Record(image, reply) => {
                let result = (|| {
                    if recorder.is_none() {
                        recorder = Some(Recorder::connect(&url, fps, token.clone())?);
                    }
                    recorder.as_mut().unwrap().record(image)?;
                    Ok(None)
                })();
                let _ = reply.send(result);
            }
            Command::Close => return recorder.as_mut().map_or(Ok(()), |r| Ok(r.close()?)),
            Command::Abort => break,
        }
    }
    Ok(())
}

#[derive(Default)]
pub(crate) struct Sessions(Vec<Rc<Session>>);

impl Sessions {
    pub(crate) async fn finish(&self, abort: bool) -> Result<()> {
        // A close explicitly requested by JS reports its error through its Promise.
        let implicit: Vec<_> = self
            .0
            .iter()
            .map(|session| !session.closing.get())
            .collect();
        for s in &self.0 {
            s.finish(abort);
        }
        let wait = || join_all(self.0.iter().map(|s| s.wait()));
        let results = match tokio::time::timeout(Duration::from_secs(5), wait()).await {
            Ok(results) => results,
            Err(_) => {
                for s in &self.0 {
                    s.finish(true);
                }
                tokio::time::timeout(Duration::from_secs(2), wait()).await?;
                return Err(crate::Error::MediaShutdown);
            }
        };
        for (result, implicit) in results.into_iter().zip(implicit) {
            if implicit {
                result?;
            }
        }
        Ok(())
    }
}
impl Drop for Sessions {
    fn drop(&mut self) {
        for s in &self.0 {
            s.finish(true);
        }
    }
}

fn error(e: impl std::fmt::Display) -> boa_engine::JsError {
    JsNativeError::error().with_message(e.to_string()).into()
}
fn invalid() -> JsNativeError {
    JsNativeError::typ().with_message("invalid media receiver")
}

#[derive(Trace, Finalize, JsData)]
struct Builder {
    #[unsafe_ignore_trace]
    kind: Kind,
    url: String,
    username: Option<String>,
    password: Option<String>,
    fps: u32,
}

impl Builder {
    fn endpoint(&self) -> JsResult<String> {
        if self.url.is_empty() || self.url.contains('\0') {
            return Err(JsNativeError::typ()
                .with_message("expected a media URL or path")
                .into());
        }
        if self.url.contains("://") {
            let mut url = url::Url::parse(&self.url).map_err(|_| error("invalid media URL"))?;
            if url.scheme() != "rtsp" || url.host().is_none() {
                return Err(error("expected an RTSP URL"));
            }
            if let Some(user) = &self.username {
                url.set_username(user)
                    .map_err(|_| error("invalid RTSP username"))?;
            }
            if let Some(pass) = &self.password {
                url.set_password(Some(pass))
                    .map_err(|_| error("invalid RTSP credentials"))?;
            }
            Ok(url.into())
        } else {
            if self.username.is_some() || self.password.is_some() {
                return Err(error("credentials require RTSP"));
            }
            Ok(self.url.clone())
        }
    }
}

pub(super) fn builder(kind: Kind, ctx: &mut Context) -> JsResult<JsValue> {
    let data = Builder {
        kind,
        url: String::new(),
        username: None,
        password: None,
        fps: DEFAULT_FPS,
    };
    let mut builder = ObjectInitializer::with_native_data(data, ctx);
    for name in ["setUrl", "setUsername", "setPassword"] {
        builder.function(
            NativeFunction::from_copy_closure(move |this, args, _| {
                let object = this.as_object().ok_or_else(invalid)?;
                let mut b = object.downcast_mut::<Builder>().ok_or_else(invalid)?;
                let value = args
                    .get_or_undefined(0)
                    .as_string()
                    .ok_or_else(|| JsNativeError::typ().with_message("expected string"))?
                    .to_std_string()
                    .map_err(|_| error("invalid Unicode"))?;
                match name {
                    "setUrl" => b.url = value,
                    "setUsername" => b.username = Some(value),
                    _ => b.password = Some(value),
                }
                Ok(this.clone())
            }),
            js_string!(name),
            1,
        );
    }
    if kind == Kind::Publish {
        builder.function(
            NativeFunction::from_fn_ptr(|this, args, _| {
                let fps = args
                    .get_or_undefined(0)
                    .as_number()
                    .filter(|n| n.fract() == 0.0 && (1.0..=1000.0).contains(n))
                    .ok_or_else(|| {
                        JsNativeError::range().with_message("frame rate must be 1..=1000 fps")
                    })?;
                this.as_object()
                    .ok_or_else(invalid)?
                    .downcast_mut::<Builder>()
                    .ok_or_else(invalid)?
                    .fps = fps as u32;
                Ok(this.clone())
            }),
            js_string!("setFrameRate"),
            1,
        );
    }
    Ok(builder
        .function(
            NativeFunction::from_fn_ptr(|this, _, ctx| {
                let object = this.as_object().ok_or_else(invalid)?;
                let b = object.downcast_ref::<Builder>().ok_or_else(invalid)?;
                let session = Session::start(b.kind, b.endpoint()?, b.fps).map_err(error)?;
                let mut sessions = ctx
                    .get_data::<RefCell<Sessions>>()
                    .expect("registered sessions")
                    .borrow_mut();
                sessions.0.retain(|s| s.finished.borrow().is_none());
                sessions.0.push(session.clone());
                drop(sessions);
                Ok(match b.kind {
                    Kind::Capture => grabber::Grabber::from_data(grabber::Grabber(session), ctx)?,
                    Kind::Publish => {
                        recorder::Recorder::from_data(recorder::Recorder(session), ctx)?
                    }
                }
                .into())
            }),
            js_string!("build"),
            0,
        )
        .build()
        .into())
}

pub(super) fn operation(
    session: JsResult<Rc<Session>>,
    frame: JsResult<Option<Frame>>,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let result = (|| {
        let session = session?;
        let frame = frame?;
        if session.closing.get() || session.busy.get() {
            return Err(error("media session closed or busy"));
        }
        let (reply, rx) = oneshot::channel();
        let cmd = match frame {
            Some(image) => Command::Record(image, reply),
            None => Command::Grab(reply),
        };
        session
            .tx
            .send(cmd)
            .map_err(|_| error("media worker stopped"))?;
        session.busy.set(true);
        Ok(JsPromise::from_async_fn(
            async move |ctx| {
                let result = rx.await;
                session.busy.set(false);
                match result.map_err(error)?.map_err(error)? {
                    Some(frame) => image::wrap(frame, &mut ctx.borrow_mut()),
                    None => Ok(JsValue::undefined()),
                }
            },
            ctx,
        ))
    })();
    Ok(result.or_else(|e| JsPromise::reject(e, ctx))?.into())
}

pub(super) fn close(session: JsResult<Rc<Session>>, ctx: &mut Context) -> JsResult<JsValue> {
    let session = match session {
        Ok(s) => s,
        Err(e) => return Ok(JsPromise::reject(e, ctx)?.into()),
    };
    session.finish(false);
    Ok(JsPromise::from_async_fn(
        async move |_| {
            session.wait().await.map_err(error)?;
            Ok(JsValue::undefined())
        },
        ctx,
    )
    .into())
}
