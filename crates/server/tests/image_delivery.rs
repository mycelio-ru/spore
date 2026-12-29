use channel::Operation;
use image::Image;
use runtime::Message;
use runtime::instance::InstanceId;
use server::{Builder, config::ConfigFile};
use std::{path::Path, sync::Arc, time::Duration};
use tokio::sync::watch;

async fn accepted<T>(op: Operation<T>) -> T {
    match op {
        Operation::Ready(value) => value,
        Operation::Pending(wait) => wait.await.expect("channel operation cancelled"),
        Operation::Closed => panic!("unexpected EOF"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn three_instances_share_pixels_until_the_last_consumer_finishes() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/image_delivery");
    let config = toml::from_str::<ConfigFile>(include_str!("fixtures/image_delivery/config.toml"))
        .unwrap()
        .resolve(&dir)
        .unwrap();
    let host = InstanceId::next();
    let builder = Builder::new(config);
    let pixels = vec![1, 2, 3, 4, 5, 6];
    let pixel_address = pixels.as_ptr();
    let captured = std::time::Instant::now();
    let frame = Arc::new(
        Image::from_rgb8(2, 1, pixels)
            .unwrap()
            .with_capture_time(captured),
    );
    let weak = Arc::downgrade(&frame);
    let input = builder.runtime.channel("input").unwrap();
    let source = tokio::spawn(async move {
        accepted(input.send(
            host,
            Arc::new(runtime::Fields::from([(
                "frame".encode_utf16().collect(),
                runtime::Field::Image(frame),
            )])),
        ))
        .await;
    });

    let result = builder.runtime.channel("result").unwrap();
    let release = builder.runtime.channel("release").unwrap();
    let observe = async {
        let early = result.recv(host);
        let packet = accepted(early).await;
        let Some(runtime::Field::Image(early)) =
            packet.get(&"frame".encode_utf16().collect::<Vec<_>>())
        else {
            panic!("expected early frame")
        };
        assert_eq!(Arc::as_ptr(early), weak.as_ptr());
        assert_eq!(early.pixels().as_ptr(), pixel_address);
        assert_eq!(early.captured_at(), Some(captured));
        drop(packet);

        let ready = release.recv(host);
        assert_eq!(accepted(ready).await, Message::default());
        // The slow consumer still holds its JS wrapper. Let the other contexts exit and Boa collect.
        loop {
            boa_gc::force_collect();
            if weak.strong_count() == 1 {
                break;
            }
            tokio::task::yield_now().await;
        }

        let resume = release.send(host, Message::default());
        accepted(resume).await;
        let late = result.recv(host);
        let packet = accepted(late).await;
        let Some(runtime::Field::Image(late)) =
            packet.get(&"frame".encode_utf16().collect::<Vec<_>>())
        else {
            panic!("expected late frame")
        };
        assert_eq!(Arc::as_ptr(late), weak.as_ptr());
        assert_eq!(late.pixels().as_ptr(), pixel_address);
        assert_eq!(late.captured_at(), Some(captured));
        assert_eq!(late.pixels(), [1, 2, 3, 4, 5, 6]);
        drop(packet);
        while weak.upgrade().is_some() {
            tokio::task::yield_now().await;
            boa_gc::force_collect();
        }
        accepted(release.send(host, Message::default())).await;
        Ok(())
    };
    let (_stop, signal) = watch::channel(false);
    tokio::time::timeout(Duration::from_secs(5), async {
        tokio::try_join!(builder.run(signal), observe)
    })
    .await
    .expect("image delivery timed out")
    .unwrap();
    source.await.unwrap();
    boa_gc::force_collect();
    assert!(weak.upgrade().is_none(), "pixels outlived their last owner");
}

#[test]
fn canvas_detaches_pixels_only_on_the_first_draw_while_a_tensor_holds_them() {
    let pixels = vec![7; 3 * 2 * 3];
    let original = pixels.as_ptr();
    let frame = Image::from_rgb8(3, 2, pixels).unwrap();
    let tensor = tensor::Tensor::from_shared_u8(frame.shared_rgb8().into_dyn());
    let saved = tensor.shared_u8().unwrap();
    assert_eq!(saved.shape(), &[2, 3, 3]);
    assert_eq!(saved.as_ptr(), original);
    let mut canvas = canvas::Canvas::new(Arc::new(frame));
    assert_eq!(canvas.commit().unwrap().pixels().as_ptr(), original);

    canvas.rectangle(0, 0, 1, 1).unwrap();
    let detached = canvas.commit().unwrap().pixels().as_ptr();
    assert_ne!(detached, original);
    canvas.rectangle(2, 1, 1, 1).unwrap();
    let drawn = canvas.commit().unwrap();
    assert_eq!(drawn.pixels().as_ptr(), detached);
    assert_eq!(&drawn.pixels()[..3], &[255; 3]);
    assert_eq!(&drawn.pixels()[15..], &[255; 3]);
    assert_eq!(saved.as_slice().unwrap(), &[7; 18]);

    let restored = Image::from_shared_rgb8(saved.clone().into_dimensionality().unwrap()).unwrap();
    drop(tensor);
    assert_eq!(restored.pixels().as_ptr(), original);
    assert_eq!(restored.pixels(), &[7; 18]);
}

#[tokio::test]
async fn image_pipe_preserves_capture_time_and_isolates_canvas_writes() -> anyhow::Result<()> {
    use runtime::ChannelHandle;
    let config = toml::from_str::<ConfigFile>(
        r#"
[[channel]]
id="frames"
type="image"
capacity=1
[[channel]]
id="draw"
capacity=1
[[channel]]
id="original"
capacity=1
[[pipe]]
src="frames"
dst=["draw","original"]
"#,
    )?
    .resolve(Path::new("."))?;
    let builder = Builder::new(config);
    let channel = |id| {
        let Some(ChannelHandle::Image(sender)) = builder.runtime.channel_handle(id) else {
            panic!()
        };
        sender.clone()
    };
    let (src, draw, original) = (channel("frames"), channel("draw"), channel("original"));
    let at = std::time::Instant::now();
    let image = Arc::new(Image::from_rgb8(2, 1, vec![7; 6])?.with_capture_time(at));
    let ptr = image.pixels().as_ptr();
    src.try_send(image).unwrap();
    src.close()?;
    let (_tx, stop) = watch::channel(false);
    tokio::time::timeout(Duration::from_secs(5), builder.run(stop)).await??;
    let mut canvas = canvas::Canvas::new(draw.reader().unwrap().try_recv()?.unwrap());
    assert_eq!(canvas.commit()?.pixels().as_ptr(), ptr);
    canvas.rectangle(0, 0, 1, 1)?;
    assert_ne!(canvas.commit()?.pixels().as_ptr(), ptr);
    let saved = original.reader().unwrap().try_recv()?.unwrap();
    assert_eq!(saved.captured_at(), Some(at));
    assert_eq!(saved.pixels().as_ptr(), ptr);
    assert_eq!(saved.pixels(), [7; 6]);
    Ok(())
}
