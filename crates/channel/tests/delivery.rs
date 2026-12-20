use channel::TryRecvError;
use channel::{Buffer, Channel, Operation, Pending};

fn pending<T>(op: Operation<T>) -> Pending<T> {
    match op {
        Operation::Pending(wait) => wait,
        _ => panic!("operation completed too soon"),
    }
}

#[test]
fn try_send_returns_ownership_without_registering_a_writer() {
    use std::sync::Arc;

    let packet = Arc::new(7);
    for capacity in [0, 1] {
        let ch = Channel::<u8, _>::new(Buffer::Block(capacity));
        if capacity == 1 {
            ch.try_send(Arc::new(1)).unwrap();
        }
        let mut waiting = pending(ch.send(1, Arc::new(2)));
        let returned = ch.try_send(packet.clone()).unwrap_err().into_inner();
        assert!(Arc::ptr_eq(&packet, &returned));
        assert_eq!(waiting.try_recv(), Err(TryRecvError::Empty));
        if capacity == 1 {
            assert_eq!(ch.try_recv().unwrap().as_deref(), Some(&1));
        }
        assert_eq!(ch.try_recv().unwrap().as_deref(), Some(&2));
        assert_eq!(waiting.try_recv(), Ok(()));
        assert!(ch.try_recv().unwrap().is_none());
        drop(pending(ch.recv(2)));
        let mut reader = pending(ch.recv(3));
        ch.try_send(returned).unwrap();
        assert!(Arc::ptr_eq(&packet, &reader.try_recv().unwrap()));
        assert!(ch.try_recv().unwrap().is_none());
    }
}

#[test]
fn zero_capacity_pairs_readers_and_writers_in_arrival_order() {
    let ch = Channel::new(Buffer::Block(0));
    let mut first = pending(ch.recv(1));
    let mut second = pending(ch.recv(2));
    assert!(matches!(ch.send(3, 10), Operation::Ready(())));
    assert!(matches!(ch.send(3, 20), Operation::Ready(())));
    ch.cancel(&1);
    assert_eq!(second.try_recv(), Ok(20));
    assert_eq!(first.try_recv(), Ok(10));

    let mut a = pending(ch.send(1, 30));
    let mut b = pending(ch.send(2, 40));
    assert_eq!(ch.try_recv().unwrap(), Some(30));
    assert_eq!(a.try_recv(), Ok(()));
    assert_eq!(b.try_recv(), Err(TryRecvError::Empty));
    assert!(matches!(ch.recv(3), Operation::Ready(v) if v == 40));
    assert_eq!(b.try_recv(), Ok(()));
    assert_eq!(ch.try_recv().unwrap(), None);
}

#[test]
fn accepting_a_blocked_write_refills_the_buffer_before_its_sender_resumes() {
    let waits = prometheus::HistogramVec::new(
        prometheus::HistogramOpts::new("wait", "Wait"),
        &["operation", "outcome"],
    )
    .unwrap();
    let ch = Channel::with_metrics(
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
    assert_eq!(ch.try_recv().unwrap(), Some(1));
    assert_eq!(ready.get_sample_count(), 1);
    ch.cancel(&2);
    assert_eq!(a.try_recv(), Ok(()));
    assert_eq!(b.try_recv(), Err(TryRecvError::Empty));
    assert_eq!(ch.try_recv().unwrap(), Some(2));
    assert_eq!(b.try_recv(), Ok(()));
    assert_eq!(ch.try_recv().unwrap(), Some(3));
    assert_eq!(ch.dropped(), 0);
}

#[test]
fn cancellation_removes_only_unmatched_operations_for_its_owner() {
    let ch = Channel::new(Buffer::Block(0));
    let mut cancelled_read = pending(ch.recv(1));
    let mut live_read = pending(ch.recv(2));
    ch.cancel(&1);
    assert_eq!(cancelled_read.try_recv(), Err(TryRecvError::Cancelled));
    assert!(matches!(ch.send(3, 1), Operation::Ready(())));
    assert_eq!(live_read.try_recv(), Ok(1));
    let mut cancelled_write = pending(ch.send(1, 2));
    let mut live_write = pending(ch.send(2, 3));
    ch.cancel(&1);
    assert_eq!(cancelled_write.try_recv(), Err(TryRecvError::Cancelled));
    assert_eq!(ch.try_recv().unwrap(), Some(3));
    assert_eq!(live_write.try_recv(), Ok(()));
    assert_eq!(ch.try_recv().unwrap(), None);
}

#[test]
fn drop_preserves_handoffs_and_counts_only_buffer_evictions() {
    let ch = Channel::new(Buffer::DropOldest(2.try_into().unwrap()));
    let mut reader = pending(ch.recv(1));
    for i in 1..=5 {
        assert_eq!(ch.try_send(i), Ok(()));
    }
    ch.cancel(&1);
    ch.cancel(&2);
    assert_eq!(reader.try_recv(), Ok(1));
    assert_eq!(ch.dropped(), 2);
    assert_eq!(ch.try_recv().unwrap(), Some(4));
    assert_eq!(ch.try_recv().unwrap(), Some(5));
    assert_eq!(ch.try_recv().unwrap(), None);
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
    let ch = Channel::with_metrics(
        Buffer::Block(0),
        Metrics {
            wait: Some(wait.clone()),
            pending: Some(gauges.clone()),
            ..Default::default()
        },
    );
    let count = |op, result| wait.with_label_values(&[op, result]).get_sample_count();
    assert_eq!(ch.try_recv().unwrap(), None);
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
    assert_eq!(cancelled.try_recv(), Err(TryRecvError::Cancelled));
    assert_eq!(gauges.send.get(), 2);
    assert_eq!(ch.try_recv().unwrap(), Some(13));
    assert_eq!(writer.try_recv(), Ok(()));
    assert_eq!(gauges.send.get(), 0);
    assert_eq!(count("send", "ready"), 1);
    assert_eq!(count("send", "cancelled"), 2);
    let _left = pending(ch.recv(4));
    drop(ch);
    assert_eq!(gauges.recv.get(), 0);
    assert_eq!(count("recv", "cancelled"), 2);
}
