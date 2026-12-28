use crate::{ConfirmationError, Error};
use std::{num::NonZeroU32, time::Duration};
use tokio::time::{Instant, sleep, timeout};

#[derive(Clone, Copy, Debug)]
pub struct ReadRetry {
    pub max_attempts: NonZeroU32,
    pub initial_delay_ms: u32,
    pub max_delay_ms: u32,
    pub multiplier: NonZeroU32,
    pub jitter: bool,
}

impl Default for ReadRetry {
    fn default() -> Self {
        Self {
            max_attempts: NonZeroU32::new(3).unwrap(),
            initial_delay_ms: 50,
            max_delay_ms: 500,
            multiplier: NonZeroU32::new(2).unwrap(),
            jitter: true,
        }
    }
}

impl ReadRetry {
    /// The caller must supply a repeatable, read-only operation outside a transaction.
    /// The budget covers every attempt and pause. Dropping this future cancels retries.
    pub async fn run<T, F: Future<Output = Result<T, Error>>>(
        &self,
        budget: Duration,
        mut read: impl FnMut() -> F,
    ) -> Result<T, Error> {
        let start = Instant::now();
        timeout(budget, async {
            let mut delay = self.initial_delay_ms.min(self.max_delay_ms);
            let mut attempts = 0;
            loop {
                // Both the sleep and the deadline can become ready in one turn.
                if start.elapsed() >= budget {
                    return Err(Error::ReadDeadline);
                }
                attempts += 1;
                let result = read().await;
                if start.elapsed() >= budget {
                    return Err(Error::ReadDeadline);
                }
                match result {
                    Err(Error::OutcomeUnknown(
                        ConfirmationError::Transport(_) | ConfirmationError::Timeout(_),
                    )) => {}
                    result => return result,
                }
                if attempts == self.max_attempts.get() {
                    return Err(Error::ReadUnavailable { attempts });
                }
                let wait = if self.jitter {
                    fastrand::u32(delay / 2..=delay)
                } else {
                    delay
                };
                sleep(Duration::from_millis(wait.into())).await;
                delay = delay
                    .saturating_mul(self.multiplier.get())
                    .min(self.max_delay_ms);
            }
        })
        .await
        .unwrap_or(Err(Error::ReadDeadline))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[tokio::test]
    async fn session_read_bounds_pending_io_and_redacts_permanent_errors() {
        let db = crate::Database::init(Default::default());
        let mut calls = 0;
        let result = db
            .read(Duration::from_millis(20), |_| {
                calls += 1;
                std::future::pending::<Result<(), Error>>()
            })
            .await;
        assert!(matches!(result, Err(Error::ReadDeadline)));
        assert_eq!(calls, 1);

        let error = db
            .read(Duration::from_secs(1), |_| {
                calls += 1;
                std::future::ready(Err::<(), _>(Error::Conversion {
                    index: 0,
                    reason: "secret-marker".into(),
                }))
            })
            .await
            .unwrap_err();
        assert_eq!(calls, 2);
        assert!(matches!(error, Error::ReadFailed));
        assert!(!format!("{error:?}").contains("secret-marker"));
    }

    #[tokio::test]
    async fn only_transient_reads_retry_within_the_total_budget() {
        let attempts = Cell::new(0);
        let retry = ReadRetry {
            initial_delay_ms: 1,
            jitter: false,
            ..Default::default()
        };
        let transient = || async {
            attempts.set(attempts.get() + 1);
            Err::<(), _>(Error::OutcomeUnknown(ConfirmationError::Timeout(
                Duration::from_millis(1),
            )))
        };
        let budget = Duration::from_secs(1);
        assert!(matches!(
            retry.run(budget, transient).await,
            Err(Error::ReadUnavailable { attempts: 3 })
        ));
        assert_eq!(attempts.replace(0), 3);
        let result = retry
            .run(budget, || async {
                attempts.set(attempts.get() + 1);
                Err::<(), _>(Error::Conversion {
                    index: 0,
                    reason: "unexpected type".into(),
                })
            })
            .await;
        assert!(matches!(result, Err(Error::Conversion { .. })));
        assert_eq!(attempts.replace(0), 1);
        let long = ReadRetry {
            initial_delay_ms: 500,
            ..retry
        };
        let short = Duration::from_millis(20);
        assert!(matches!(
            long.run(short, transient).await,
            Err(Error::ReadDeadline)
        ));
        assert_eq!(attempts.replace(0), 1);
        assert!(timeout(short, long.run(budget, transient)).await.is_err());
        assert_eq!(attempts.get(), 1);
    }
}
