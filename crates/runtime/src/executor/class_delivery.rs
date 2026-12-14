use super::Executor;
use crate::{
    bindings::{ChannelAccess, Registry},
    instance::InstanceGroup,
    module::Module,
};
use channel::{Buffer, Channel, Operation};
use image::Image;
use std::{cell::RefCell, path::Path, rc::Rc, sync::Arc, time::Duration};
use tokio::sync::watch;

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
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
    stop: watch::Receiver<bool>,
) -> anyhow::Result<Executor> {
    let access = ChannelAccess {
        id: group.new_instance().id,
        channels,
    };
    Executor::new(
        root(),
        group,
        stop,
        access,
        Default::default(),
        Default::default(),
        Default::default(),
    )
}

async fn exchange(receiver: &str) -> anyhow::Result<()> {
    let sender = group("sender");
    let host = sender.new_instance().id;
    let receiver = group(receiver);
    let channels = Registry::new(
        [("input", 1), ("output", 1), ("classes", 2)]
            .into_iter()
            .map(|(name, capacity)| {
                (
                    name.into(),
                    Rc::new(RefCell::new(Channel::new(Buffer::Block(capacity)))),
                )
            })
            .collect(),
    );
    let frame = Arc::new(Image::from_rgb8(2, 1, vec![1, 2, 3, 4, 5, 6])?);
    let original = Arc::downgrade(&frame);
    assert!(matches!(
        channels["input"].borrow_mut().send(
            host,
            Arc::new(channel::Fields::from([(
                "frame".encode_utf16().collect(),
                channel::Field::Image(frame)
            )]))
        ),
        Operation::Ready(())
    ));
    let (_stop, signal) = watch::channel(false);
    let send = instance(&sender, channels.clone(), signal.clone())?;
    tokio::time::timeout(Duration::from_secs(5), async {
        send.run().await?;
        boa_gc::force_collect();
        instance(&receiver, channels.clone(), signal)?.run().await
    })
    .await??;
    let output = channels["output"].borrow_mut().try_recv();
    if receiver.id == "receiver" {
        let packet = output.unwrap();
        let Some(channel::Field::Image(output)) =
            packet.get(&"frame".encode_utf16().collect::<Vec<_>>())
        else {
            panic!("missing nested image")
        };
        assert_eq!(original.as_ptr(), Arc::as_ptr(output));
    } else {
        assert!(output.is_none());
    }
    Ok(())
}

#[tokio::test]
async fn restores_independent_va_snapshots_after_sender_exits() -> anyhow::Result<()> {
    exchange("receiver").await
}

#[tokio::test]
async fn metadata_is_readable_without_importing_detection_classes() -> anyhow::Result<()> {
    exchange("missing").await
}
