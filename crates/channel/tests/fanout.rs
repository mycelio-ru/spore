use channel::TryRecvError;
use channel::{Buffer, Channel, Fanout, Operation};
use std::sync::{Arc, Barrier};

#[test]
fn cancelling_a_rendezvous_reader_cannot_commit_only_one_branch() {
    let a = Arc::new(Channel::new(Buffer::Block(0)));
    let b = Arc::new(Channel::new(Buffer::Block(0)));
    let route = Fanout::new(vec![a.clone(), b.clone()]).unwrap();
    let message = Arc::new(42);
    for i in 0..32 {
        let Operation::Pending(mut first) = a.recv(1) else {
            panic!("expected rendezvous")
        };
        let Operation::Pending(mut second) = b.recv(2) else {
            panic!("expected rendezvous")
        };
        let start = Barrier::new(2);
        let sent = std::thread::scope(|scope| {
            scope.spawn(|| {
                start.wait();
                if i % 2 == 0 {
                    first.close();
                } else {
                    a.cancel(&1);
                }
            });
            start.wait();
            route.try_send(&message).is_ok()
        });
        if sent {
            assert!(Arc::ptr_eq(&first.try_recv().unwrap(), &message));
            assert!(Arc::ptr_eq(&second.try_recv().unwrap(), &message));
        } else {
            assert_eq!(first.try_recv(), Err(TryRecvError::Cancelled));
            assert_eq!(second.try_recv(), Err(TryRecvError::Empty));
            let Operation::Pending(mut replacement) = a.recv(3) else {
                panic!("expected rendezvous")
            };
            assert!(route.try_send(&message).is_ok());
            assert!(Arc::ptr_eq(&replacement.try_recv().unwrap(), &message));
            assert!(Arc::ptr_eq(&second.try_recv().unwrap(), &message));
        }
    }
    assert_eq!(Arc::strong_count(&message), 1);
}

#[test]
fn overlapping_routes_commit_in_the_same_order_at_shared_destinations() {
    let a = Arc::new(Channel::<u8, _>::new(Buffer::Block(128)));
    let b = Arc::new(Channel::new(Buffer::Block(128)));
    let forward = Fanout::new(vec![a.clone(), b.clone()]).unwrap();
    let reverse = Fanout::new(vec![b.clone(), a.clone()]).unwrap();
    let start = Barrier::new(2);
    std::thread::scope(|scope| {
        for (route, offset) in [(&forward, 0), (&reverse, 64)] {
            let start = &start;
            scope.spawn(move || {
                start.wait();
                for n in offset..offset + 64 {
                    assert!(route.try_send(&Arc::new(n)).is_ok());
                }
            });
        }
    });
    let mut values = Vec::new();
    for _ in 0..128 {
        let message = a.try_recv().unwrap().unwrap();
        assert!(Arc::ptr_eq(&message, &b.try_recv().unwrap().unwrap()));
        values.push(*message);
    }
    values.sort_unstable();
    assert_eq!(values, (0..128).collect::<Vec<_>>());
}

#[test]
fn closing_a_branch_never_commits_a_partial_delivery() {
    for _ in 0..32 {
        let a = Arc::new(Channel::new(Buffer::Block(0)));
        let b = Arc::new(Channel::new(Buffer::Block(1)));
        let route = Fanout::new(vec![a.clone(), b.clone()]).unwrap();
        let Operation::Pending(mut read) = a.recv(1) else {
            panic!()
        };
        let start = Barrier::new(2);
        let result = std::thread::scope(|scope| {
            scope.spawn(|| {
                start.wait();
                b.close().unwrap();
            });
            start.wait();
            route.try_send(&42)
        });
        if result.is_ok() {
            assert_eq!(read.try_recv(), Ok(42));
            assert_eq!(b.try_recv(), Ok(Some(42)));
        } else {
            assert!(matches!(result, Err(channel::TrySendError::Closed(_))));
            assert_eq!(read.try_recv(), Err(TryRecvError::Empty));
        }
        assert_eq!(b.try_recv(), Err(channel::WaitError::Closed));
        assert!(matches!(
            route.try_send(&43),
            Err(channel::TrySendError::Closed(_))
        ));
    }
}
