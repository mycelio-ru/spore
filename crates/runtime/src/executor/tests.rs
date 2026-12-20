use super::*;
use boa_engine::{JsValue, NativeFunction, js_string};
use std::{cell::RefCell, time::Duration};
use tokio::sync::oneshot;

fn script(code: &str) -> Executor {
    let jobs = Rc::new(Jobs::default());
    let mut ctx = Context::builder()
        .job_executor(jobs.clone())
        .build()
        .unwrap();
    let module = Module::parse(Source::from_bytes(code), None, &mut ctx).unwrap();
    Executor { ctx, jobs, module }
}

#[tokio::test]
async fn rust_promise_resumes_its_owner_once_after_peer_runs() {
    type Trace = Rc<RefCell<Vec<&'static str>>>;
    let trace = Trace::default();
    let (release, wait) = oneshot::channel::<i32>();
    let mut reader =
        script("const saved = 17; if (await waitForPeer() !== saved) throw Error(); resumed();");
    reader.ctx.insert_data(trace.clone());
    reader.ctx.insert_data(wait);
    reader
        .ctx
        .register_global_builtin_callable(
            js_string!("waitForPeer"),
            0,
            NativeFunction::from_async_fn(async |_, _, ctx| {
                let wait = {
                    let mut ctx = ctx.borrow_mut();
                    ctx.get_data::<Trace>()
                        .unwrap()
                        .borrow_mut()
                        .push("waiting");
                    ctx.remove_data::<oneshot::Receiver<i32>>().unwrap()
                };
                Ok(wait.await.unwrap().into())
            }),
        )
        .unwrap();
    reader
        .ctx
        .register_global_builtin_callable(
            js_string!("resumed"),
            0,
            NativeFunction::from_fn_ptr(|_, _, ctx| {
                ctx.get_data::<Trace>()
                    .unwrap()
                    .borrow_mut()
                    .push("resumed");
                Ok(JsValue::undefined())
            }),
        )
        .unwrap();

    let mut peer = script("release();");
    peer.ctx.insert_data(trace.clone());
    peer.ctx.insert_data(release);
    peer.ctx
        .register_global_builtin_callable(
            js_string!("release"),
            0,
            NativeFunction::from_fn_ptr(|_, _, ctx| {
                ctx.get_data::<Trace>().unwrap().borrow_mut().push("peer");
                ctx.remove_data::<oneshot::Sender<i32>>()
                    .unwrap()
                    .send(17)
                    .unwrap();
                Ok(JsValue::undefined())
            }),
        )
        .unwrap();

    let reader = reader.run();
    tokio::pin!(reader);
    assert!(futures_util::poll!(&mut reader).is_pending());
    assert_eq!(*trace.borrow(), ["waiting"]);
    peer.run().await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), reader)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(*trace.borrow(), ["waiting", "peer", "resumed"]);
}

#[test]
fn debugger_statement_continues_in_the_same_eval() {
    let result = Context::default()
        .eval(Source::from_bytes("let steps = 1; debugger; ++steps;"))
        .unwrap();
    assert_eq!(result, JsValue::from(2));
}

#[tokio::test]
async fn boa_timeout_wakes_a_pending_module() {
    let task = script(
        r#"
        const words = new Int32Array(new SharedArrayBuffer(4));
        if (await Atomics.waitAsync(words, 0, 0, 1).value !== "timed-out") throw Error();
    "#,
    );
    tokio::time::timeout(Duration::from_secs(2), task.run())
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn named_fields_survive_three_instances_without_copying() -> anyhow::Result<()> {
    use crate::Field;
    use crate::{
        bindings::{ChannelAccess, Registry},
        module::Module as AppModule,
    };
    use channel::{Buffer, Channel, Operation};
    use std::sync::Arc;
    let group = InstanceGroup {
        id: "worker".into(),
        module: Arc::new(AppModule {
            name: "worker".into(),
            entrypoint: Default::default(),
        }),
        vars: Default::default(),
        scale: Default::default(),
        restart: Default::default(),
    };
    let channels = Registry::new(
        ["input", "output"]
            .into_iter()
            .map(|name| {
                (
                    name.to_owned(),
                    crate::ChannelHandle::Message(crate::ChannelSender {
                        channel: Arc::new(Channel::new(Buffer::Block(1))),
                        pipe_source: false,
                        incoming: None,
                    }),
                )
            })
            .collect(),
    );
    let host = group.new_instance().id;
    let frame = Arc::new(image::Image::from_rgb8(1, 1, vec![1, 2, 3])?);
    let pixels = Arc::downgrade(&frame);
    assert!(matches!(
        channels["input"].message().unwrap().send(
            host,
            Arc::new(crate::Fields::from([(
                "frame".encode_utf16().collect(),
                crate::Field::Image(frame)
            )]))
        ),
        Operation::Ready(())
    ));
    let (_stop, signal) = watch::channel(false);
    let stages = [
        r#"const frame = (await Channel.get("input").recv()).getField("frame");
           const msg = Message.builder().setField("metadata", Codec.marshal({id: 7})).setField("frame", frame).build();
           await Channel.get("output").send(msg);"#,
        r#"const msg = Channel.get("input").tryRecv();
           if (msg.getField("frame").width !== 1) throw Error("missing frame");
           await Channel.get("output").send(msg);"#,
        r#"const msg = await Channel.get("input").recv();
           if (Codec.unmarshal(msg.getField("metadata")).id !== 7 || msg.getField("frame").height !== 1)
               throw Error("incomplete fields");"#,
    ];
    let mut metadata = None;
    for (i, code) in stages.iter().enumerate() {
        let mut executor = script(code);
        bindings::register(
            &mut executor.ctx,
            &group.vars,
            signal.clone(),
            ChannelAccess {
                id: group.new_instance().id,
                channels: channels.clone(),
            },
            Default::default(),
        )
        .map_err(|e| e.into_erased(&mut executor.ctx))?;
        tokio::time::timeout(Duration::from_secs(5), executor.run()).await??;
        boa_gc::force_collect();
        if i < 2 {
            let packet = channels["output"]
                .message()
                .unwrap()
                .channel
                .try_recv()
                .unwrap()
                .expect("stage output");
            let fields = &packet;
            let Some(Field::Image(image)) = fields.get(&"frame".encode_utf16().collect::<Vec<_>>())
            else {
                panic!("missing image")
            };
            let Some(Field::Bytes(bytes)) =
                fields.get(&"metadata".encode_utf16().collect::<Vec<_>>())
            else {
                panic!("missing bytes")
            };
            assert_eq!(Arc::as_ptr(image), pixels.as_ptr());
            let first = metadata.get_or_insert_with(|| Arc::downgrade(bytes));
            assert_eq!(first.as_ptr(), Arc::as_ptr(bytes));
            assert!(matches!(
                channels["input"].message().unwrap().send(host, packet),
                Operation::Ready(())
            ));
        }
    }
    assert!(metadata.unwrap().upgrade().is_none());
    assert!(pixels.upgrade().is_none());
    Ok(())
}

#[test]
fn executors_share_sessions_by_model_id() -> Result<()> {
    use crate::{config::ConfigFile, models::load_models};
    use std::sync::Arc;

    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/project/inference");
    let mut config = toml::from_str::<ConfigFile>(include_str!(
        "../../../../examples/project/inference/config.toml"
    ))?
    .resolve(&dir)?;
    let extra = crate::config::ModelConfig {
        engine: crate::config::ModelEngine::OnnxRuntime,
        path: config.models["double_cpu"].path.clone(),
        provider: crate::config::ModelProvider::Cpu,
    };
    config.models.insert("independent".into(), extra);
    let registry = load_models(&config.models)?;
    let group = &config.groups["cpu"];
    let (_stop, signal) = watch::channel(false);
    let new_instance = || {
        Executor::new(
            &config.module_dir,
            group,
            signal.clone(),
            bindings::ChannelAccess {
                id: group.new_instance().id,
                channels: Default::default(),
            },
            bindings::Resources {
                models: registry.clone(),
                metrics: config.metrics.clone(),
                ..Default::default()
            },
        )
    };
    let first = new_instance()?;
    let second = new_instance()?;
    let first_models = first
        .ctx
        .get_data::<crate::models::ModelRegistry>()
        .unwrap();
    let second_models = second
        .ctx
        .get_data::<crate::models::ModelRegistry>()
        .unwrap();
    assert!(Rc::ptr_eq(first_models, second_models));
    assert_eq!(registry.len(), 2);
    assert!(Arc::ptr_eq(
        &first_models["double_cpu"],
        &second_models["double_cpu"]
    ));
    assert!(!Arc::ptr_eq(
        &first_models["double_cpu"],
        &first_models["independent"]
    ));
    Ok(())
}

mod model;
