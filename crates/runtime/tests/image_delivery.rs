use channel::{Message, Operation};
use image::Image;
use runtime::{Runtime, config::ConfigFile};
use std::{path::Path, sync::Arc, time::Duration};
use tokio::sync::watch;

async fn accepted<T>(op: Operation<T>) -> T {
    match op {
        Operation::Ready(value) => value,
        Operation::Pending(wait) => wait.await.expect("channel operation cancelled"),
    }
}

#[tokio::test]
async fn three_instances_share_pixels_until_the_last_consumer_finishes() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/image_delivery");
    let config = toml::from_str::<ConfigFile>(include_str!("fixtures/image_delivery/config.toml"))
        .unwrap()
        .resolve(&dir)
        .unwrap();
    let host = config.groups["source"].new_instance().id;
    let runtime = Runtime::new(config);
    let pixels = vec![1, 2, 3, 4, 5, 6];
    let pixel_address = pixels.as_ptr();
    let frame = Arc::new(Image::from_rgb8(2, 1, pixels).unwrap());
    let weak = Arc::downgrade(&frame);
    let input = runtime.channel("input").unwrap();
    assert!(matches!(
        input.borrow_mut().send(
            host,
            Arc::new(channel::Fields::from([(
                "frame".encode_utf16().collect(),
                channel::Field::Image(frame)
            )]))
        ),
        Operation::Ready(())
    ));

    let result = runtime.channel("result").unwrap();
    let release = runtime.channel("release").unwrap();
    let observe = async {
        let early = result.borrow_mut().recv(host);
        let packet = accepted(early).await;
        let Some(channel::Field::Image(early)) =
            packet.get(&"frame".encode_utf16().collect::<Vec<_>>())
        else {
            panic!("expected early frame")
        };
        assert_eq!(Arc::as_ptr(early), weak.as_ptr());
        assert_eq!(early.pixels().as_ptr(), pixel_address);
        drop(packet);

        let ready = release.borrow_mut().recv(host);
        assert_eq!(accepted(ready).await, Message::default());
        // The slow consumer still holds its JS wrapper. Let the other contexts exit and Boa collect.
        loop {
            boa_gc::force_collect();
            if weak.strong_count() == 1 {
                break;
            }
            tokio::task::yield_now().await;
        }

        let resume = release.borrow_mut().send(host, Message::default());
        accepted(resume).await;
        let late = result.borrow_mut().recv(host);
        let packet = accepted(late).await;
        let Some(channel::Field::Image(late)) =
            packet.get(&"frame".encode_utf16().collect::<Vec<_>>())
        else {
            panic!("expected late frame")
        };
        assert_eq!(Arc::as_ptr(late), weak.as_ptr());
        assert_eq!(late.pixels().as_ptr(), pixel_address);
        assert_eq!(late.pixels(), [1, 2, 3, 4, 5, 6]);
        Ok(())
    };
    let (_stop, signal) = watch::channel(false);
    tokio::time::timeout(Duration::from_secs(5), async {
        tokio::try_join!(runtime.run(signal), observe)
    })
    .await
    .expect("image delivery timed out")
    .unwrap();
    boa_gc::force_collect();
    assert!(weak.upgrade().is_none(), "pixels outlived their last owner");
}
