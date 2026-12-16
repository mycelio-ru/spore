use channel::{Buffer, Channel, Message, Operation};
use tokio::sync::oneshot::{Receiver, error::TryRecvError};

fn pending<T>(op: Operation<T>) -> Receiver<T> {
    match op {
        Operation::Pending(wait) => wait,
        Operation::Ready(_) => panic!("operation completed too soon"),
    }
}

#[test]
fn zero_capacity_pairs_readers_and_writers_in_arrival_order() {
    let mut ch = Channel::new(Buffer::Block(0));
    let mut first = pending(ch.recv(1));
    let mut second = pending(ch.recv(2));
    assert!(matches!(ch.send(3, 10), Operation::Ready(())));
    assert!(matches!(ch.send(3, 20), Operation::Ready(())));
    ch.cancel(&1);
    assert_eq!(second.try_recv(), Ok(20));
    assert_eq!(first.try_recv(), Ok(10));

    let mut a = pending(ch.send(1, 30));
    let mut b = pending(ch.send(2, 40));
    assert_eq!(ch.try_recv(), Some(30));
    assert_eq!(a.try_recv(), Ok(()));
    assert_eq!(b.try_recv(), Err(TryRecvError::Empty));
    assert!(matches!(ch.recv(3), Operation::Ready(v) if v == 40));
    assert_eq!(b.try_recv(), Ok(()));
    assert_eq!(ch.try_recv(), None);
}

#[test]
fn accepting_a_blocked_write_refills_the_buffer_before_its_sender_resumes() {
    let waits = prometheus::HistogramVec::new(
        prometheus::HistogramOpts::new("wait", "Wait"),
        &["operation", "outcome"],
    )
    .unwrap();
    let mut ch = Channel::with_metrics(
        Buffer::Block(1),
        channel::metrics::Metrics {
            wait: Some(waits.clone()),
            ..Default::default()
        },
    );
    let ready = waits.with_label_values(&["send", "ready"]);
    assert!(matches!(ch.send(1, 1), Operation::Ready(())));
    let mut a = pending(ch.send(2, 2));
    let mut b = pending(ch.send(3, 3));
    assert_eq!(a.try_recv(), Err(TryRecvError::Empty));
    assert_eq!(ready.get_sample_count(), 0);
    assert_eq!(ch.try_recv(), Some(1));
    assert_eq!(ready.get_sample_count(), 1);
    ch.cancel(&2);
    assert_eq!(a.try_recv(), Ok(()));
    assert_eq!(b.try_recv(), Err(TryRecvError::Empty));
    assert_eq!(ch.try_recv(), Some(2));
    assert_eq!(b.try_recv(), Ok(()));
    assert_eq!(ch.try_recv(), Some(3));
    assert_eq!(ch.dropped(), 0);
}

#[test]
fn cancellation_removes_only_unmatched_operations_for_its_owner() {
    let mut ch = Channel::new(Buffer::Block(0));
    let mut cancelled_read = pending(ch.recv(1));
    let mut live_read = pending(ch.recv(2));
    ch.cancel(&1);
    assert_eq!(cancelled_read.try_recv(), Err(TryRecvError::Closed));
    assert!(matches!(ch.send(3, 1), Operation::Ready(())));
    assert_eq!(live_read.try_recv(), Ok(1));
    let mut cancelled_write = pending(ch.send(1, 2));
    let mut live_write = pending(ch.send(2, 3));
    ch.cancel(&1);
    assert_eq!(cancelled_write.try_recv(), Err(TryRecvError::Closed));
    assert_eq!(ch.try_recv(), Some(3));
    assert_eq!(live_write.try_recv(), Ok(()));
    assert_eq!(ch.try_recv(), None);
}

#[test]
fn drop_preserves_handoffs_and_counts_only_buffer_evictions() {
    let mut ch = Channel::new(Buffer::DropOldest(2.try_into().unwrap()));
    let mut reader = pending(ch.recv(1));
    for i in 1..=5 {
        assert!(matches!(ch.send(2, i), Operation::Ready(())));
    }
    ch.cancel(&1);
    ch.cancel(&2);
    assert_eq!(reader.try_recv(), Ok(1));
    assert_eq!(ch.dropped(), 2);
    assert_eq!(ch.try_recv(), Some(4));
    assert_eq!(ch.try_recv(), Some(5));
    assert_eq!(ch.try_recv(), None);
}

#[test]
fn fields_are_evicted_or_cancelled_together() {
    use channel::{Field, Fields};
    use std::sync::Arc;

    let bytes = Arc::new(vec![7]);
    let frame = Arc::new(image::Image::from_rgb8(1, 1, vec![1, 2, 3]).unwrap());
    let weak_bytes = Arc::downgrade(&bytes);
    let weak_frame = Arc::downgrade(&frame);
    let fields = Arc::new(Fields::from([
        (vec![1], Field::Bytes(bytes)),
        (vec![2], Field::Image(frame)),
    ]));

    let mut drop_oldest = Channel::new(Buffer::DropOldest(1.try_into().unwrap()));
    let mut blocking = Channel::new(Buffer::Block(1));
    let mut direct = Channel::new(Buffer::Block(0));
    let packet = || fields.clone();
    assert!(matches!(
        drop_oldest.send(1, packet()),
        Operation::Ready(())
    ));
    assert!(matches!(
        blocking.send(1, Message::default()),
        Operation::Ready(())
    ));
    let mut blocked = pending(blocking.send(2, packet()));
    let mut rendezvous = pending(direct.send(3, packet()));
    let Some(received) = direct.try_recv() else {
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
    assert_eq!(drop_oldest.try_recv(), Some(Message::default()));
    assert_eq!(weak_bytes.strong_count(), 1);
    assert_eq!(weak_frame.strong_count(), 1);
    blocking.cancel(&2);
    assert_eq!(blocked.try_recv(), Err(TryRecvError::Closed));
    assert_eq!(blocking.try_recv(), Some(Message::default()));
    assert!(weak_bytes.upgrade().is_none() && weak_frame.upgrade().is_none());
}

#[test]
fn registered_waits_end_once_on_handoff_owner_cancel_or_closed_receiver() {
    use channel::metrics::{Metrics, Pending};
    use prometheus::{HistogramOpts, HistogramVec, IntGauge};
    let wait = HistogramVec::new(
        HistogramOpts::new("wait", "Wait"),
        &["operation", "outcome"],
    )
    .unwrap();
    let gauges = Pending {
        send: IntGauge::new("send", "Send").unwrap(),
        recv: IntGauge::new("recv", "Receive").unwrap(),
    };
    let mut ch = Channel::with_metrics(
        Buffer::Block(0),
        Metrics {
            wait: Some(wait.clone()),
            pending: Some(gauges.clone()),
            ..Default::default()
        },
    );
    let count = |op, result| wait.with_label_values(&[op, result]).get_sample_count();
    assert_eq!(ch.try_recv(), None);
    let expired = pending(ch.recv(1));
    let mut reader = pending(ch.recv(2));
    assert_eq!(gauges.recv.get(), 2);
    drop(expired);
    assert!(matches!(ch.send(3, 10), Operation::Ready(())));
    assert_eq!(reader.try_recv(), Ok(10));
    assert_eq!(gauges.recv.get(), 0);
    assert_eq!(count("recv", "ready"), 1);
    assert_eq!(count("recv", "cancelled"), 1);

    drop(pending(ch.send(1, 11)));
    let mut cancelled = pending(ch.send(2, 12));
    let mut writer = pending(ch.send(3, 13));
    assert_eq!(gauges.send.get(), 3);
    ch.cancel(&2);
    ch.cancel(&2);
    assert_eq!(cancelled.try_recv(), Err(TryRecvError::Closed));
    assert_eq!(gauges.send.get(), 2);
    assert_eq!(ch.try_recv(), Some(13));
    assert_eq!(writer.try_recv(), Ok(()));
    assert_eq!(gauges.send.get(), 0);
    assert_eq!(count("send", "ready"), 1);
    assert_eq!(count("send", "cancelled"), 2);
    let _left = pending(ch.recv(4));
    drop(ch);
    assert_eq!(gauges.recv.get(), 0);
    assert_eq!(count("recv", "cancelled"), 2);
}
