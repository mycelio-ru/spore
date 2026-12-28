use super::*;
use crate::{Message, config::ConfigFile};
use std::time::Duration;

#[tokio::test]
async fn channel_preserves_fifo_under_backpressure() -> Result<()> {
    exercise(false).await
}

#[tokio::test]
async fn stopping_peers_removes_only_pending_channel_operations() -> Result<()> {
    exercise(true).await
}

async fn exercise(cancel: bool) -> Result<()> {
    for threads in [1, 2] {
        for capacity in [0, 1] {
            tokio::time::timeout(Duration::from_secs(5), exchange(threads, capacity, cancel))
                .await
                .with_context(|| format!("threads={threads} capacity={capacity}"))??;
        }
    }
    Ok(())
}

async fn exchange(threads: usize, capacity: usize, cancel: bool) -> Result<()> {
    let dir = tempfile::tempdir()?;
    std::fs::write(
        dir.path().join("sender.js"),
        format!(
            r#"
        const data = Channel.get("data");
        let accepted = 0;
        const sends = Array.from({{length: 16}}, (_, i) => {{
            const n = Bytes.copyFrom(new Uint8Array([i]));
            return data.send(Message.builder().setField("n", n).build()).then(() => accepted++);
        }});
        await Promise.resolve();
        if (accepted !== {capacity}) throw Error("accepted " + accepted);
        await Channel.get("ready").send(Message.builder().build());
        await Promise.all(sends);
        "#
        ),
    )?;
    std::fs::write(
        dir.path().join("receiver.js"),
        format!(
            r#"
        const data = Channel.get("data");
        await Channel.get("go").recv();
        for (let i = 0; i < {count}; i++) {{
            const n = (await data.recv()).getField("n").toUint8Array()[0];
            if (n !== i) throw Error("received " + n + " at " + i);
        }}
        if (data.tryRecv() !== undefined) throw Error("extra message");
        if ({cancel}) {{
            const pending = data.recv();
            await Channel.get("ready").send(Message.builder().build());
            await pending;
        }}
        "#,
            count = if cancel { capacity } else { 16 }
        ),
    )?;
    let project = format!(
        r#"
        [runtime]
        instance_threads = {threads}
        [[module]]
        name = "sender"
        entrypoint = "sender.js"
        [[instance]]
        id = "sender"
        module = "sender"
        [[module]]
        name = "receiver"
        entrypoint = "receiver.js"
        [[instance]]
        id = "receiver"
        module = "receiver"
        [[channel]]
        id = "data"
        capacity = {capacity}
        publish = true
        [[channel]]
        id = "ready"
        capacity = 0
        publish = true
        [[channel]]
        id = "go"
        capacity = 0
        publish = true
    "#
    );
    let runtime = Runtime::new(toml::from_str::<ConfigFile>(&project)?.resolve(dir.path())?);
    let (pool, _) = Pool::start(&runtime, &Resources::default())?;
    let (_shutdown, stop) = watch::channel(false);
    let mut monitor = stop.clone();
    let ready = runtime.channel("ready").unwrap();
    let go = runtime.channel("go").unwrap();
    let data = runtime.channel("data").unwrap();
    let launch = |name: &str, owner| {
        let group = &runtime.config.groups[name];
        let id = group.new_instance().id;
        (
            id,
            Box::pin(pool.run(group, id, owner, stop.clone(), None, None)),
        )
    };
    let writer = ExecutionContext::default();
    let reader = ExecutionContext::default();
    let (tx, mut sender) = launch("sender", writer.clone());
    let (rx, mut receiver) = launch("receiver", reader.clone());
    assert!(futures_util::poll!(&mut sender).is_pending());
    assert!(ready.wait_readable(&mut monitor).await);
    assert!(ready.try_recv()?.is_some());
    assert!(futures_util::poll!(&mut receiver).is_pending());
    assert!(go.wait_writable(&mut monitor).await);
    assert_eq!(pool.routes.borrow()[&tx], 0);
    assert_eq!(pool.routes.borrow()[&rx], threads - 1);

    if cancel {
        writer.cancel();
        assert_eq!(sender.await?, ExitReason::Stopped);
        assert!(go.try_send(Message::default()).is_ok());
        assert!(ready.wait_readable(&mut monitor).await);
        assert!(ready.try_recv()?.is_some());
        reader.cancel();
        assert_eq!(receiver.await?, ExitReason::Stopped);
        assert_eq!(data.try_send(Message::default()).is_ok(), capacity == 1);
        assert_eq!(data.try_recv()?.is_some(), capacity == 1);
    } else {
        assert!(go.try_send(Message::default()).is_ok());
        assert_eq!(receiver.await?, ExitReason::Completed);
        assert_eq!(sender.await?, ExitReason::Completed);
    }
    assert!(pool.routes.borrow().is_empty());
    Ok(())
}
