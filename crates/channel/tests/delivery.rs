use channel::{Buffer, Channel, Message, Operation};
use tokio::sync::oneshot::{Receiver, error::TryRecvError};

fn n(value: i32) -> Message {
    Message::Number(value.into())
}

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
    assert!(matches!(ch.send(3, n(10)), Operation::Ready(())));
    assert!(matches!(ch.send(3, n(20)), Operation::Ready(())));
    ch.cancel(&1);
    assert_eq!(second.try_recv(), Ok(n(20)));
    assert_eq!(first.try_recv(), Ok(n(10)));

    let mut a = pending(ch.send(1, n(30)));
    let mut b = pending(ch.send(2, n(40)));
    assert_eq!(ch.try_recv(), Some(n(30)));
    assert_eq!(a.try_recv(), Ok(()));
    assert_eq!(b.try_recv(), Err(TryRecvError::Empty));
    assert!(matches!(ch.recv(3), Operation::Ready(v) if v == n(40)));
    assert_eq!(b.try_recv(), Ok(()));
    assert_eq!(ch.try_recv(), None);
}

#[test]
fn accepting_a_blocked_write_refills_the_buffer_before_its_sender_resumes() {
    let mut ch = Channel::new(Buffer::Block(1));
    assert!(matches!(ch.send(1, n(1)), Operation::Ready(())));
    let mut a = pending(ch.send(2, n(2)));
    let mut b = pending(ch.send(3, n(3)));
    assert_eq!(a.try_recv(), Err(TryRecvError::Empty));
    assert_eq!(ch.try_recv(), Some(n(1)));
    ch.cancel(&2);
    assert_eq!(a.try_recv(), Ok(()));
    assert_eq!(b.try_recv(), Err(TryRecvError::Empty));
    assert_eq!(ch.try_recv(), Some(n(2)));
    assert_eq!(b.try_recv(), Ok(()));
    assert_eq!(ch.try_recv(), Some(n(3)));
    assert_eq!(ch.dropped(), 0);
}

#[test]
fn cancellation_removes_only_unmatched_operations_for_its_owner() {
    let mut ch = Channel::new(Buffer::Block(0));
    let mut cancelled_read = pending(ch.recv(1));
    let mut live_read = pending(ch.recv(2));
    ch.cancel(&1);
    assert_eq!(cancelled_read.try_recv(), Err(TryRecvError::Closed));
    assert!(matches!(ch.send(3, n(1)), Operation::Ready(())));
    assert_eq!(live_read.try_recv(), Ok(n(1)));
    let mut cancelled_write = pending(ch.send(1, n(2)));
    let mut live_write = pending(ch.send(2, n(3)));
    ch.cancel(&1);
    assert_eq!(cancelled_write.try_recv(), Err(TryRecvError::Closed));
    assert_eq!(ch.try_recv(), Some(n(3)));
    assert_eq!(live_write.try_recv(), Ok(()));
    assert_eq!(ch.try_recv(), None);
}

#[test]
fn drop_preserves_handoffs_and_counts_only_buffer_evictions() {
    let mut ch = Channel::new(Buffer::DropOldest(2.try_into().unwrap()));
    let mut reader = pending(ch.recv(1));
    for i in 1..=5 {
        assert!(matches!(ch.send(2, n(i)), Operation::Ready(())));
    }
    ch.cancel(&1);
    ch.cancel(&2);
    assert_eq!(reader.try_recv(), Ok(n(1)));
    assert_eq!(ch.dropped(), 2);
    assert_eq!(ch.try_recv(), Some(n(4)));
    assert_eq!(ch.try_recv(), Some(n(5)));
    assert_eq!(ch.try_recv(), None);
}
