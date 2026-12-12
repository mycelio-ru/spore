use super::{Executor, Loader};
use crate::{
    bindings::{self, ChannelAccess, Registry},
    instance::InstanceGroup,
    module::Module,
};
use boa_engine::{
    Context, JsArgs, JsNativeError, JsResult, JsValue, NativeFunction, js_string,
    object::builtins::JsArray,
};
use channel::{Buffer, Channel, Message, Operation};
use image::Image;
use std::{cell::RefCell, path::Path, rc::Rc, sync::Arc, time::Duration};
use tokio::sync::watch;

// One channel admission owns the graph description and all its native attachments.
struct Packet {
    graph: String,
    images: Vec<Arc<Image>>,
}

type Pipe = Rc<RefCell<Channel<(), Packet>>>;

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
}

fn imported_type(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let key = args
        .get_or_undefined(0)
        .to_string(ctx)?
        .to_std_string_escaped();
    let (path, export) = key
        .split_once('#')
        .ok_or_else(|| JsNativeError::typ().with_message("expected module#export"))?;
    let loader = ctx.downcast_module_loader::<Loader>().unwrap();
    match loader.files.get(&loader.root.join(path)) {
        Some(module) => module.get_value(js_string!(export), ctx),
        None => Ok(JsValue::undefined()),
    }
}

fn send_packet(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let graph = args
        .get_or_undefined(0)
        .to_string(ctx)?
        .to_std_string_escaped();
    let array = args
        .get_or_undefined(1)
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("expected images"))?;
    let array = JsArray::from_object(array)?;
    let mut images = Vec::new();
    for i in 0..array.length(ctx)? {
        images.push(
            bindings::image_snapshot(&array.get(i, ctx)?)
                .ok_or_else(|| JsNativeError::typ().with_message("unsupported class attachment"))?,
        );
    }
    let op = ctx
        .get_data::<Pipe>()
        .unwrap()
        .borrow_mut()
        .send((), Packet { graph, images });
    bindings::promise(Ok(op), ctx, |(), _| JsValue::undefined())
}

fn recv_packet(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let op = ctx.get_data::<Pipe>().unwrap().borrow_mut().recv(());
    bindings::promise(Ok(op), ctx, |packet, ctx| {
        let images: Vec<_> = packet
            .images
            .into_iter()
            .map(|frame| bindings::wrap_image(frame, ctx))
            .collect();
        let images = JsArray::from_iter(images, ctx);
        JsArray::from_iter([js_string!(packet.graph).into(), images.into()], ctx).into()
    })
}

fn group(name: &str) -> InstanceGroup {
    let entrypoint = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/class_delivery")
        .join(format!("{name}.js"));
    InstanceGroup {
        id: name.into(),
        module: Arc::new(Module {
            name: name.into(),
            entrypoint,
        }),
        vars: Default::default(),
        scale: Default::default(),
        restart: Default::default(),
    }
}

fn instance(
    group: &InstanceGroup,
    channels: Registry,
    pipe: Pipe,
    stop: watch::Receiver<bool>,
) -> anyhow::Result<Executor> {
    let access = ChannelAccess {
        id: group.new_instance().id,
        channels,
    };
    let mut executor = Executor::new(root(), group, stop, access, Default::default())?;
    executor.ctx.insert_data(pipe);
    for (name, length, function) in [
        (
            "importedType",
            1,
            NativeFunction::from_fn_ptr(imported_type),
        ),
        ("sendPacket", 2, NativeFunction::from_fn_ptr(send_packet)),
        ("recvPacket", 0, NativeFunction::from_fn_ptr(recv_packet)),
    ] {
        executor
            .ctx
            .register_global_builtin_callable(js_string!(name), length, function)
            .map_err(|e| e.into_erased(&mut executor.ctx))?;
    }
    Ok(executor)
}

async fn exchange(receiver: &str) -> anyhow::Result<()> {
    let sender = group("sender");
    let host = sender.new_instance().id;
    let receiver = group(receiver);
    let channels = Registry::new(
        ["input", "output"]
            .into_iter()
            .map(|name| {
                (
                    name.into(),
                    Rc::new(RefCell::new(Channel::new(Buffer::Block(1)))),
                )
            })
            .collect(),
    );
    let frame = Arc::new(Image::from_rgb8(2, 1, vec![1, 2, 3, 4, 5, 6])?);
    assert!(matches!(
        channels["input"]
            .borrow_mut()
            .send(host, Message::Image(frame.clone())),
        Operation::Ready(())
    ));
    let pipe = Rc::new(RefCell::new(Channel::new(Buffer::Block(0))));
    let (_stop, signal) = watch::channel(false);
    let send = instance(&sender, channels.clone(), pipe.clone(), signal.clone())?;
    let recv = instance(&receiver, channels.clone(), pipe, signal)?;
    tokio::time::timeout(Duration::from_secs(5), async {
        tokio::try_join!(send.run(), recv.run())
    })
    .await??;
    let output = channels["output"].borrow_mut().try_recv();
    if receiver.id == "receiver" {
        let Some(Message::Image(output)) = output else {
            panic!("missing nested image")
        };
        assert!(Arc::ptr_eq(&frame, &output));
    } else {
        assert!(output.is_none());
    }
    Ok(())
}

#[tokio::test]
async fn restores_aliased_va_classes_private_fields_and_shared_references() -> anyhow::Result<()> {
    exchange("receiver").await
}

#[tokio::test]
async fn missing_import_fails_at_get_data_after_delivery() -> anyhow::Result<()> {
    exchange("missing").await
}
