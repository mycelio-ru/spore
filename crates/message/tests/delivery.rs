use channel::TryRecvError;
use channel::{Buffer, Channel, Fanout, Operation};
use message::{Field, Fields};
use std::sync::Arc;

type Message = message::Message<()>;

#[test]
fn fields_are_evicted_or_cancelled_together() {
    let bytes = Arc::new(vec![7]);
    let frame = Arc::new(image::Image::from_rgb8(1, 1, vec![1, 2, 3]).unwrap());
    let weak_bytes = Arc::downgrade(&bytes);
    let weak_frame = Arc::downgrade(&frame);
    let fields = Arc::new(Fields::from([
        (vec![1], Field::Bytes(bytes)),
        (vec![2], Field::Image(frame)),
    ]));

    let drop_oldest = Channel::new(Buffer::DropOldest(1.try_into().unwrap()));
    let blocking = Channel::new(Buffer::Block(1));
    let direct = Channel::new(Buffer::Block(0));
    let packet = || fields.clone();
    assert!(matches!(
        drop_oldest.send(1, packet()),
        Operation::Ready(())
    ));
    assert!(matches!(
        blocking.send(1, Message::default()),
        Operation::Ready(())
    ));
    let Operation::Pending(mut blocked) = blocking.send(2, packet()) else {
        panic!("expected backpressure")
    };
    let Operation::Pending(mut rendezvous) = direct.send(3, packet()) else {
        panic!("expected rendezvous")
    };
    let Some(received) = direct.try_recv().unwrap() else {
        panic!("missing rendezvous fields")
    };
    assert!(Arc::ptr_eq(&fields, &received));
    assert_eq!(rendezvous.try_recv(), Ok(()));
    drop(received);
    drop(fields);
    assert!(matches!(
        drop_oldest.send(1, Message::default()),
        Operation::Ready(())
    ));
    assert_eq!(drop_oldest.dropped(), 1);
    assert_eq!(drop_oldest.try_recv().unwrap(), Some(Message::default()));
    assert_eq!(weak_bytes.strong_count(), 1);
    assert_eq!(weak_frame.strong_count(), 1);
    blocking.cancel(&2);
    assert_eq!(blocked.try_recv(), Err(TryRecvError::Cancelled));
    assert_eq!(blocking.try_recv().unwrap(), Some(Message::default()));
    assert!(weak_bytes.upgrade().is_none() && weak_frame.upgrade().is_none());
}

#[test]
fn blocked_branch_preserves_every_queue_then_delivers_shared_fields_once() {
    let latest = Arc::new(Channel::<u8, Message>::new(Buffer::DropOldest(
        1.try_into().unwrap(),
    )));
    let full = Arc::new(Channel::new(Buffer::Block(1)));
    let route = Fanout::new(vec![latest.clone(), full.clone()]).unwrap();
    let old = Message::default();
    latest.try_send(old.clone()).unwrap();
    full.try_send(old.clone()).unwrap();
    let bytes = Arc::new(vec![7]);
    let frame = Arc::new(image::Image::from_rgb8(1, 1, vec![1, 2, 3]).unwrap());
    let message = Arc::new(Fields::from([
        (vec![1], Field::Bytes(bytes.clone())),
        (vec![2], Field::Image(frame.clone())),
    ]));
    assert!(route.try_send(&message).is_err());
    assert_eq!(latest.dropped(), 0);
    assert!(Arc::ptr_eq(&old, &full.try_recv().unwrap().unwrap()));
    assert!(route.try_send(&message).is_ok());
    assert_eq!(latest.dropped(), 1);
    for channel in [latest, full] {
        let received = channel.try_recv().unwrap().unwrap();
        assert!(Arc::ptr_eq(&message, &received));
        assert!(matches!(&received[&vec![1]], Field::Bytes(data) if Arc::ptr_eq(data, &bytes)));
        assert!(matches!(&received[&vec![2]], Field::Image(data) if Arc::ptr_eq(data, &frame)));
        assert!(channel.try_recv().unwrap().is_none());
    }
}
