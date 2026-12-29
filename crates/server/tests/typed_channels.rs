use anyhow::Result;
use server::{
    Builder,
    config::{ChannelType, ConfigFile},
};
use std::{path::Path, time::Duration};
use tokio::sync::watch;

fn config(source: &str) -> Result<server::config::Project> {
    toml::from_str::<ConfigFile>(source)?
        .resolve(Path::new("."))
        .map_err(anyhow::Error::from)
}

#[test]
fn types_follow_entire_pipe_components_in_both_directions() -> Result<()> {
    let source = r#"
[[channel]]
id="a"
capacity=1
[[channel]]
id="b"
capacity=0
[[channel]]
id="tap"
capacity=1
[[channel]]
id="middle"
capacity=1
[[channel]]
id="leaf"
capacity=1
[[pipe]]
src="middle"
dst=["leaf"]
[[pipe]]
src="b"
dst=["middle"]
[[pipe]]
src="a"
dst=["middle","tap"]
"#;
    let typed = |s: &str, id: &str, kind: &str| {
        s.replace(
            &format!("id=\"{id}\""),
            &format!("id=\"{id}\"\ntype='{kind}'"),
        )
    };
    for (id, kind) in [
        ("a", "message"),
        ("b", "image"),
        ("leaf", "bytes"),
        ("tap", "tensor"),
    ] {
        let c = config(&typed(source, id, kind))?;
        assert!(
            c.settings
                .channels
                .values()
                .all(|ch| ch.kind.as_str() == kind)
        );
    }
    assert!(
        config(source)?
            .settings
            .channels
            .values()
            .all(|ch| ch.kind == ChannelType::Message)
    );
    let err = config(&typed(&typed(source, "a", "bytes"), "leaf", "image"))
        .err()
        .unwrap()
        .to_string();
    for word in ["pipe", "'a'", "'leaf'", "bytes", "image"] {
        assert!(err.contains(word), "{err}");
    }
    assert!(config(&typed(source, "tap", "other")).is_err());
    assert!(config(&typed(source, "tap", "signal")).is_err());
    let bound = format!(
        "{source}\n[[audio-input]]\nid='mic'\n[[signal-graph]]\nid='radio'\n[signal-graph.ports]\n'audio-input.mic.pcm_out'='a'"
    );
    assert!(
        config(&typed(&bound, "leaf", "signal"))?
            .settings
            .channels
            .values()
            .all(|ch| ch.kind == ChannelType::Signal)
    );
    let err = config(&typed(&bound, "leaf", "message"))
        .err()
        .unwrap()
        .to_string();
    assert!(
        err.contains("audio-input.mic.pcm_out") && err.contains("leaf") && err.contains("message"),
        "{err}"
    );
    Ok(())
}

#[test]
fn existing_project_types_resolve_without_opening_devices() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/project");
    let mut count = 0;
    for folder in ["hackrf", "hackrf-tx", "nfm", "meter", "media", "pp"] {
        let base = root.join(folder);
        let path = base.join(if folder == "media" {
            "file.toml"
        } else {
            "config.toml"
        });
        let c = toml::from_str::<ConfigFile>(&std::fs::read_to_string(path)?)?.resolve(&base)?;
        let kind = if matches!(folder, "pp" | "media") {
            ChannelType::Message
        } else {
            count += c.settings.channels.len();
            ChannelType::Signal
        };
        assert!(
            c.settings.channels.values().all(|ch| ch.kind == kind),
            "{folder}"
        );
    }
    assert_eq!(count, 10);
    Ok(())
}

#[tokio::test]
async fn js_channels_preserve_typed_values_backpressure_and_eof() -> Result<()> {
    let dir = tempfile::tempdir()?;
    std::fs::write(
        dir.path().join("test.js"),
        include_str!("fixtures/typed_channels.js"),
    )?;
    let mut source = String::from(
        r#"
[system.metrics]
enabled=true
[[module]]
name="test"
entrypoint="test.js"
[[instance]]
id="consumer"
module="test"
[[instance.scheduler]]
min=1
max=1
[instance.scheduler.restart]
policy="on_failure"
delay='1ms'
max_retries=1
[[channel]]
id="attempt"
capacity=1
publish=true
"#,
    );
    for kind in ["message", "image", "tensor", "bytes"] {
        for (name, capacity, policy) in [
            ("direct", 1, "drop"),
            ("pending", 0, "block"),
            ("cancel", 0, "block"),
            ("source", 0, "block"),
            ("left", 1, "block"),
            ("right", 0, "block"),
        ] {
            source += &format!(
                "[[channel]]\nid='{kind}_{name}'\ncapacity={capacity}\npolicy='{policy}'\npublish=true\n"
            );
            if matches!(name, "direct" | "pending" | "cancel" | "left") {
                source +=
                    &format!("type='{kind}'\n[[channel.metrics]]\ncollect=['buffer','traffic']\n");
            }
        }
        source += &format!("[[pipe]]\nsrc='{kind}_source'\ndst=['{kind}_left','{kind}_right']\n");
    }
    let builder = Builder::new(toml::from_str::<ConfigFile>(&source)?.resolve(dir.path())?);
    let (_tx, stop) = watch::channel(false);
    tokio::time::timeout(Duration::from_secs(8), builder.run(stop)).await??;
    Ok(())
}

#[test]
fn tensor_fanout_preserves_sliced_storage_after_sender_exits() -> Result<()> {
    use channel::{Buffer, Channel, Fanout};
    use std::sync::Arc;
    let left = Arc::new(Channel::<u8, _>::new(Buffer::Block(2)));
    let right = Arc::new(Channel::<u8, _>::new(Buffer::Block(2)));
    let pipe = Fanout::new(vec![left.clone(), right.clone()]).unwrap();
    let dense = tensor::Tensor::from_u8(&[2, 3], (0..6).collect())?;
    let address = dense.shared_u8().unwrap().as_ptr();
    let slice = dense.slice(&[0..2, 1..3])?;
    assert!(pipe.try_send(&dense).is_ok());
    assert!(pipe.try_send(&slice).is_ok());
    drop((pipe, dense, slice));
    for queue in [left, right] {
        let first = queue.try_recv()?.unwrap();
        assert_eq!(first.shared_u8().unwrap().as_ptr(), address);
        let second = queue.try_recv()?.unwrap();
        let view = second.shared_u8().unwrap();
        assert_eq!(view.as_ptr(), address.wrapping_add(1));
        assert_eq!(view.strides(), &[3, 1]);
        assert_eq!(view.iter().copied().collect::<Vec<_>>(), [1, 2, 4, 5]);
    }
    Ok(())
}

#[tokio::test]
async fn native_instance_and_http_handler_share_one_bytes_queue() -> Result<()> {
    use runtime::{ChannelHandle, http::HttpRequest};
    use std::sync::Arc;
    let dir = tempfile::tempdir()?;
    std::fs::write(
        dir.path().join("worker.js"),
        r#"
const bytes = Channel.get("bytes");
const data = await bytes.recv();
if (data.byteLength !== 0) throw Error("expected empty payload");
await bytes.send(data);
await Channel.get("ready").send(Message.builder().build());
await Channel.get("stop").recv();
"#,
    )?;
    std::fs::write(
        dir.path().join("handler.js"),
        r#"
export async function forward() {
    const bytes = Channel.get("bytes");
    await bytes.send(await bytes.recv());
    bytes.close();
    return {status:204};
}
"#,
    )?;
    let config = toml::from_str::<ConfigFile>(
        r#"
[[channel]]
id="bytes"
publish=true
capacity=1
type="bytes"
[[channel]]
id="ready"
capacity=1
publish=true
[[channel]]
id="stop"
capacity=1
publish=true
[[module]]
name="handler"
entrypoint="handler.js"
[[module]]
name="worker"
entrypoint="worker.js"
[[instance]]
id="worker"
module="worker"
"#,
    )?
    .resolve(dir.path())?;
    let handler = config.settings.modules["handler"].clone();
    let builder = Builder::new(config);
    let Some(ChannelHandle::Bytes(bytes)) = builder.runtime.channel_handle("bytes") else {
        panic!()
    };
    let queue = bytes.reader().unwrap().clone();
    let data = Arc::new(Vec::new());
    bytes.try_send(data.clone()).unwrap();
    let ready = builder.runtime.channel("ready").unwrap();
    let stop = builder.runtime.channel("stop").unwrap();
    let (_tx, mut signal) = watch::channel(false);
    let runtime = builder.prepare(signal.clone()).await?;
    let http = runtime.dispatcher();
    let run = runtime.run(signal.clone());
    let exchange = async {
        assert!(ready.wait_readable(&mut signal).await);
        let request = HttpRequest {
            method: http::http::Method::GET,
            uri: "/".parse().unwrap(),
            headers: Default::default(),
            body: vec![],
            upgrade: None,
            params: vec![],
        };
        let response = http.call(handler, "forward".into(), request).await.unwrap();
        assert_eq!(response.status(), 204);
        assert!(Arc::ptr_eq(&data, &queue.try_recv().unwrap().unwrap()));
        assert_eq!(queue.try_recv(), Err(channel::WaitError::Closed));
        stop.try_send(runtime::Message::default()).unwrap();
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(run, exchange)
    })
    .await?;
    result.map_err(Into::into)
}
