use super::*;
use std::{pin::pin, time::Duration};
use tokio::sync::oneshot;

fn root(subject: &str) -> ExecutionContext {
    let mut access = Access::default();
    access.subject = subject.into();
    ExecutionContext::root(access)
}

#[tokio::test]
async fn native_continuations_keep_their_subject_and_deadline() {
    for reverse in [false, true] {
        let start = Instant::now();
        let a = root("A").child(Some(start + Duration::from_secs(30)));
        let b = root("B").child(Some(start + Duration::from_secs(60)));
        let (send_a, wait_a) = oneshot::channel();
        let (send_b, wait_b) = oneshot::channel();
        let probe = async |name: &str, seconds, wait: oneshot::Receiver<()>| {
            let check = || {
                let current = ExecutionContext::current();
                assert_eq!(current.access.subject, name);
                assert_eq!(
                    current.deadline(),
                    Some(start + Duration::from_secs(seconds))
                );
            };
            check();
            wait.await.unwrap();
            check();
            tokio::task::yield_now().await;
            check();
        };
        let mut first = pin!(a.run(probe("A", 30, wait_a)));
        let mut second = pin!(b.run(probe("B", 60, wait_b)));
        assert!(futures_util::poll!(&mut first).is_pending());
        assert!(futures_util::poll!(&mut second).is_pending());
        if reverse {
            send_b.send(()).unwrap();
            second.await.unwrap();
            send_a.send(()).unwrap();
            first.await.unwrap();
        } else {
            send_a.send(()).unwrap();
            first.await.unwrap();
            send_b.send(()).unwrap();
            second.await.unwrap();
        }
        assert!(CURRENT.try_with(|_| ()).is_err());
    }
}

#[tokio::test]
async fn cancellation_drops_waits_and_preserves_siblings_and_first_cause() {
    for timeout in [false, true] {
        let parent = root("owner");
        let a = parent.child(timeout.then(|| Instant::now() + Duration::from_millis(20)));
        let b = parent.child(None);
        let child = a.child(Some(Instant::now() + Duration::from_secs(60)));
        if timeout {
            assert_eq!(child.deadline(), a.deadline());
        }
        let (reply, wait) = oneshot::channel::<()>();
        let reason = if timeout {
            Stop::Deadline
        } else {
            Stop::Cancelled
        };
        {
            let mut work = pin!(child.run(async { wait.await.unwrap() }));
            assert!(futures_util::poll!(&mut work).is_pending());
            if !timeout {
                a.cancel();
            }
            assert_eq!(work.await, Err(reason));
        }
        assert!(reply.send(()).is_err());
        assert_eq!(a.branch.cancelled.receiver_count(), 0);
        assert_eq!(parent.branch.cancelled.receiver_count(), 0);
        a.cancel();
        assert_eq!(
            a.child(None).run(async { panic!("late work") }).await,
            Err(reason)
        );
        assert_eq!(b.run(async { 42 }).await, Ok(42));
        parent.cancel();
        assert_eq!(b.run(async {}).await, Err(Stop::Cancelled));
    }
}

#[test]
fn hook_path_rejects_cycles_and_limits_only_nested_hooks() -> crate::Result<()> {
    let parent = root("worker");
    let first = parent.hook("beforeStart", "a", "check")?;
    let nested = first.child(None).hook("beforeStart", "b", "check")?;
    assert!(nested.hook("beforeStart", "a", "check").is_err());
    assert!(nested.hook("afterReady", "a", "check").is_ok());
    assert!(parent.hook("beforeStart", "a", "check").is_ok());
    let mut branch = nested;
    for i in 2..8 {
        branch = branch
            .child(None)
            .hook("beforeStart", "b", &i.to_string())?;
    }
    assert!(branch.hook("beforeStart", "b", "ninth").is_err());
    Ok(())
}
