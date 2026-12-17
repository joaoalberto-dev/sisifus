//! Repeats a request that the server refused.

use std::time::Duration;

use futures::{Stream, StreamExt, stream};
use sisifus_core::{Notice, ProviderError, ProviderEvent};

/// The first request and four repetitions.
const MAX_ATTEMPTS: u32 = 5;
/// If the server asks for more than this, the user decides whether to wait.
const MAX_WAIT: Duration = Duration::from_secs(60);

/// An error, and whether repeating the request makes sense.
#[derive(Debug)]
pub(super) struct Problem {
    pub(super) error: ProviderError,
    may_retry: bool,
    /// How long the server asked to wait.
    retry_after: Option<Duration>,
}

impl Problem {
    /// An error that the server reported before any part of the reply arrived.
    pub(super) fn refused(error: ProviderError, retry_after: Option<Duration>) -> Self {
        Self {
            // The others would fail again.
            may_retry: matches!(
                error,
                ProviderError::RateLimited { .. } | ProviderError::ProviderUnavailable(_)
            ),
            error,
            retry_after,
        }
    }

    #[cfg(test)]
    pub(super) fn may_retry(&self) -> bool {
        self.may_retry
    }

    /// Returns how long to wait before the next attempt, or `None` to give up.
    fn wait_after(&self, attempt: u32, first_delay: Duration) -> Option<Duration> {
        if !self.may_retry || attempt >= MAX_ATTEMPTS {
            return None;
        }
        // Doubles each time.
        let delay = first_delay.saturating_mul(1 << (attempt - 1));
        match self.retry_after {
            Some(asked) if asked > MAX_WAIT => None,
            Some(asked) => Some(asked.max(delay)),
            None => Some(delay),
        }
    }

    /// Says why another attempt is needed. Without the time that the server asked for,
    /// because the notice has its own.
    fn reason(self) -> String {
        match self.error {
            ProviderError::RateLimited { detail, .. } => ProviderError::RateLimited {
                retry_after: None,
                detail,
            },
            error => error,
        }
        .to_string()
    }
}

/// An error that is final: part of the reply may have been shown or counted.
impl From<ProviderError> for Problem {
    fn from(error: ProviderError) -> Self {
        Self {
            error,
            may_retry: false,
            retry_after: None,
        }
    }
}

/// Plays the stream of an attempt, and starts another one when the problem allows it. Each
/// wait is announced by a notice. Dropping the stream also ends a wait.
pub(super) fn with_retries<S>(
    first_delay: Duration,
    start: impl Fn() -> S + Send,
) -> impl Stream<Item = Result<ProviderEvent, ProviderError>> + Send
where
    S: Stream<Item = Result<ProviderEvent, Problem>> + Send + Unpin,
{
    enum Next<S> {
        Play(S),
        Wait(Duration),
        End,
    }
    let state = (Next::Play(start()), start, 1);
    stream::unfold(state, move |(mut next, start, mut attempt)| async move {
        if let Next::Wait(delay) = next {
            tokio::time::sleep(delay).await;
            attempt += 1;
            next = Next::Play(start());
        }
        let Next::Play(mut events) = next else {
            return None;
        };
        let problem = match events.next().await? {
            Ok(event) => return Some((Ok(event), (Next::Play(events), start, attempt))),
            Err(problem) => problem,
        };
        // Closes the connection of this attempt before the wait.
        drop(events);
        let Some(delay) = problem.wait_after(attempt, first_delay) else {
            return Some((Err(problem.error), (Next::End, start, attempt)));
        };
        let notice = Notice::Retrying {
            attempt: attempt + 1,
            max_attempts: MAX_ATTEMPTS,
            delay_ms: delay.as_millis().try_into().unwrap_or(u64::MAX),
            reason: problem.reason(),
        };
        tracing::debug!(?notice, "the request will be repeated");
        Some((
            Ok(ProviderEvent::Notice(notice)),
            (Next::Wait(delay), start, attempt),
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    fn overloaded(retry_after: Option<u64>) -> Problem {
        Problem::refused(
            ProviderError::ProviderUnavailable("busy".into()),
            retry_after.map(Duration::from_secs),
        )
    }

    #[test]
    fn the_wait_doubles_until_the_last_attempt() {
        let waits: Vec<_> = (1..=5)
            .map(|attempt| overloaded(None).wait_after(attempt, SECOND))
            .map(|wait| wait.map(|wait| wait.as_secs()))
            .collect();

        assert_eq!(waits, [Some(1), Some(2), Some(4), Some(8), None]);
    }

    #[test]
    fn the_server_can_ask_for_a_longer_wait_but_not_too_long() {
        let wait = |asked, attempt| {
            overloaded(Some(asked))
                .wait_after(attempt, SECOND)
                .map(|wait| wait.as_secs())
        };

        assert_eq!(wait(5, 1), Some(5));
        assert_eq!(wait(5, 4), Some(8));
        assert_eq!(wait(60, 1), Some(60));
        assert_eq!(wait(61, 1), None);
        assert_eq!(wait(60, 5), None);
    }

    #[test]
    fn only_temporary_errors_are_worth_another_attempt() {
        let rate_limited = ProviderError::RateLimited {
            retry_after: None,
            detail: "why".into(),
        };
        let retried = |problem: Problem| problem.wait_after(1, SECOND).is_some();

        assert!(retried(Problem::refused(rate_limited.clone(), None)));
        assert!(!retried(rate_limited.into()));
        for error in [
            ProviderError::QuotaExceeded,
            ProviderError::Auth,
            ProviderError::ContextLengthExceeded,
            ProviderError::ModelNotFound,
            ProviderError::InvalidRequest,
            ProviderError::InvalidResponse,
            ProviderError::StreamInterrupted,
        ] {
            assert!(!retried(Problem::refused(error("why".into()), None)));
        }
    }
}
