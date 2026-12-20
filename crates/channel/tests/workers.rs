use channel::TryRecvError;
use channel::{Buffer, Channel, Operation};
use std::{
    future::Future,
    pin::{Pin, pin},
    sync::{Arc, Barrier},
    task::{Context, Waker},
    thread,
    time::Duration,
};
use tokio::sync::watch;
use tokio::time::timeout;

fn assert_waiting(future: Pin<&mut impl Future<Output = bool>>) {
    assert!(
        future
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending()
    );
}

#[tokio::test]
async fn writable_wakes_on_free_space_or_a_live_rendezvous_reader() {
    for capacity in [0, 1] {
        let channel = Channel::new(Buffer::Block(capacity));
        if capacity == 1 {
            channel.try_send(1).unwrap();
        } else {
            drop(channel.recv(1));
        }
        let (_stop, mut signal) = watch::channel(false);
        let mut writable = pin!(channel.wait_writable(&mut signal));
        assert_waiting(writable.as_mut());
        if capacity == 0 {
            let cancelled = channel.recv(3);
            channel.cancel(&3);
            assert_waiting(writable.as_mut());
            drop(cancelled);
        }
        let read = channel.recv(2);
        assert!(timeout(Duration::from_secs(2), writable).await.unwrap());
        channel.try_send(2).unwrap();
        match read {
            Operation::Closed => panic!("unexpected EOF"),
            Operation::Ready(first) => {
                assert_eq!(first, 1);
                assert_eq!(channel.try_recv().unwrap(), Some(2));
            }
            Operation::Pending(reader) => assert_eq!(reader.await.unwrap(), 2),
        }
        assert!(channel.try_recv().unwrap().is_none());
    }
}

#[tokio::test]
async fn readable_observes_buffered_messages_and_live_blocked_writers() {
    for capacity in [0, 1] {
        let channel = Channel::new(Buffer::Block(capacity));
        if capacity == 0 {
            drop(channel.send(1, 0));
        }
        let (_stop, mut signal) = watch::channel(false);
        let mut readable = pin!(channel.wait_readable(&mut signal));
        assert_waiting(readable.as_mut());
        let consumed = channel.send(3, 0);
        assert_eq!(channel.try_recv().unwrap(), Some(0));
        drop(consumed);
        assert_waiting(readable.as_mut());
        let write = channel.send(2, 1);
        assert!(timeout(Duration::from_secs(2), readable).await.unwrap());
        assert_eq!(channel.try_recv().unwrap(), Some(1));
        if let Operation::Pending(writer) = write {
            writer.await.unwrap();
        }
    }
}

#[tokio::test]
async fn stop_wakes_readiness_observers_and_preserves_messages() {
    let channel = Channel::new(Buffer::Block(0));
    let (stop, mut input) = watch::channel(false);
    let mut output = input.clone();
    let mut readable = pin!(channel.wait_readable(&mut input));
    let mut writable = pin!(channel.wait_writable(&mut output));
    assert_waiting(readable.as_mut());
    assert_waiting(writable.as_mut());
    let packet = Arc::new(1);
    let original = Arc::downgrade(&packet);
    let returned = channel.try_send(packet).unwrap_err().into_inner();
    let Operation::Pending(mut writer) = channel.send(7, returned) else {
        panic!("a readiness observer accepted the message");
    };
    stop.send(true).unwrap();
    let (read, write) = timeout(Duration::from_secs(2), async {
        tokio::join!(readable, writable)
    })
    .await
    .unwrap();
    assert!(!read && !write);
    assert_eq!(writer.try_recv(), Err(TryRecvError::Empty));
    let message = channel.try_recv().unwrap().unwrap();
    assert_eq!(original.as_ptr(), Arc::as_ptr(&message));
    writer.await.unwrap();
    drop(message);
    assert!(original.upgrade().is_none());

    let drop_oldest = Channel::<u8, _>::new(Buffer::DropOldest(1.try_into().unwrap()));
    let (stop, mut signal) = watch::channel(false);
    drop_oldest.try_send(0).unwrap();
    assert!(drop_oldest.wait_writable(&mut signal).await);
    drop(stop);
    assert!(!drop_oldest.wait_readable(&mut signal).await);
    assert!(!drop_oldest.wait_writable(&mut signal).await);
}

#[test]
fn owner_cancellation_racing_handoffs_has_one_outcome_per_message() {
    let input = Channel::new(Buffer::Block(0));
    let output = Channel::new(Buffer::Block(0));
    let packet = Arc::new(7);
    let original = Arc::downgrade(&packet);
    let Operation::Pending(mut reader) = input.recv(1) else {
        panic!("expected reader")
    };
    let Operation::Pending(mut writer) = output.send(1, packet.clone()) else {
        panic!("expected writer")
    };
    let start = Barrier::new(2);
    thread::scope(|scope| {
        scope.spawn(|| {
            start.wait();
            input.cancel(&1);
            output.cancel(&1);
        });
        start.wait();
        let send = input.try_send(packet);
        let received = output.try_recv().unwrap();
        match (writer.try_recv(), received) {
            (Ok(()), Some(message)) => assert_eq!(original.as_ptr(), Arc::as_ptr(&message)),
            (Err(TryRecvError::Cancelled), None) => {}
            _ => panic!("write result disagrees with delivery"),
        }
        match (send, reader.try_recv()) {
            (Ok(()), Ok(message))
            | (Err(channel::TrySendError::Full(message)), Err(TryRecvError::Cancelled)) => {
                assert_eq!(original.as_ptr(), Arc::as_ptr(&message));
            }
            _ => panic!("read result disagrees with delivery"),
        }
    });
    assert!(input.try_recv().unwrap().is_none() && output.try_recv().unwrap().is_none());
    assert!(original.upgrade().is_none());
}

#[tokio::test]
async fn close_drains_committed_items_and_wakes_pending_operations() {
    use channel::{TrySendError, WaitError};
    for capacity in [0, 1] {
        let ch = Channel::<u8, u8>::new(Buffer::Block(capacity));
        let (_tx, mut stop) = watch::channel(false);
        let mut readable = pin!(ch.wait_readable(&mut stop));
        assert_waiting(readable.as_mut());
        let Operation::Pending(reader) = ch.recv(1) else {
            panic!()
        };
        ch.close().unwrap();
        ch.close().unwrap();
        assert!(!readable.await);
        assert_eq!(reader.await, Err(WaitError::Closed));
        assert!(matches!(ch.recv(1), Operation::Closed));
        assert_eq!(ch.try_send(7), Err(TrySendError::Closed(7)));
        assert!(matches!(ch.send(1, 7), Operation::Closed));

        let ch = Channel::new(Buffer::Block(capacity));
        if capacity > 0 {
            ch.try_send(1).unwrap();
        }
        let Operation::Pending(writer) = ch.send(1, 2) else {
            panic!()
        };
        let mut stop = _tx.subscribe();
        let mut writable = pin!(ch.wait_writable(&mut stop));
        assert_waiting(writable.as_mut());
        ch.close().unwrap();
        assert!(!writable.await);
        assert_eq!(writer.await, Err(WaitError::Closed));
        if capacity > 0 {
            assert_eq!(ch.try_recv(), Ok(Some(1)));
        }
        assert_eq!(ch.try_recv(), Err(WaitError::Closed));
    }
}

#[test]
fn closing_with_discard_releases_the_buffer_and_rejects_pending_writes() {
    let ch = Channel::new(Buffer::Block(1));
    let item = Arc::new(1);
    ch.try_send(item.clone()).unwrap();
    let Operation::Pending(mut writer) = ch.send(1, item.clone()) else {
        panic!("expected backpressure");
    };
    ch.close_and_discard().unwrap();
    assert_eq!(writer.try_recv(), Err(TryRecvError::Closed));
    assert_eq!(Arc::strong_count(&item), 1);
    assert_eq!(ch.try_recv(), Err(channel::WaitError::Closed));
    assert!(matches!(
        ch.try_send(item),
        Err(channel::TrySendError::Closed(_))
    ));
}

#[test]
fn closing_cancelling_and_publishing_race_to_one_outcome() {
    use channel::TrySendError;
    for _ in 0..32 {
        let q = Channel::new(Buffer::Block(0));
        let Operation::Pending(mut read) = q.recv(1) else {
            panic!()
        };
        let start = Barrier::new(3);
        let item = Arc::new(7);
        let weak = Arc::downgrade(&item);
        let result = thread::scope(|scope| {
            scope.spawn(|| {
                start.wait();
                q.cancel(&1);
            });
            scope.spawn(|| {
                start.wait();
                q.close().unwrap();
            });
            start.wait();
            q.try_send(item)
        });
        match (result, read.try_recv()) {
            (Ok(()), Ok(v))
            | (Err(TrySendError::Full(v)), Err(TryRecvError::Cancelled))
            | (Err(TrySendError::Closed(v)), Err(TryRecvError::Cancelled | TryRecvError::Closed)) =>
            {
                assert_eq!(Arc::as_ptr(&v), weak.as_ptr())
            }
            _ => panic!("inconsistent terminal state"),
        }
        assert!(weak.upgrade().is_none());
        assert_eq!(q.try_recv(), Err(channel::WaitError::Closed));
    }
}
