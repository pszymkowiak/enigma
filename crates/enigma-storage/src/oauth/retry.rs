//! Retry helper for HTTP calls that may return 429 (rate-limited) or 5xx.

use std::future::Future;
use std::time::Duration;

/// Run `op` with up to `max_attempts` retries on transient failures.
///
/// On 429 with a `Retry-After` header, sleeps for the indicated time.
/// On 5xx or transport errors, uses exponential backoff (500ms × 2^n + jitter).
/// On success or 4xx (other than 429), returns immediately.
///
/// The closure receives an attempt index (0-based) for logging.
pub async fn with_retry<F, Fut, T, E>(max_attempts: u32, label: &str, mut op: F) -> Result<T, E>
where
    F: FnMut(u32) -> Fut,
    Fut: Future<Output = RetryOutcome<T, E>>,
{
    for attempt in 0..max_attempts {
        match op(attempt).await {
            RetryOutcome::Ok(v) => return Ok(v),
            RetryOutcome::Fatal(e) => return Err(e),
            RetryOutcome::Retry { error, after } => {
                if attempt + 1 == max_attempts {
                    tracing::warn!(
                        target: "enigma_storage::oauth::retry",
                        "{label}: giving up after {max_attempts} attempts",
                    );
                    return Err(error);
                }
                let wait = after.unwrap_or_else(|| {
                    let base_ms = 500u64 << attempt; // 500, 1000, 2000, ...
                    Duration::from_millis(base_ms + rand_jitter_ms(base_ms / 4))
                });
                tracing::info!(
                    target: "enigma_storage::oauth::retry",
                    attempt = attempt + 1,
                    sleep_ms = wait.as_millis() as u64,
                    "{label}: transient failure, retrying",
                );
                tokio::time::sleep(wait).await;
            }
        }
    }
    unreachable!("loop returns inside the body")
}

/// Outcome of a single retry attempt.
pub enum RetryOutcome<T, E> {
    Ok(T),
    /// Non-retryable error — bail out.
    Fatal(E),
    /// Retryable error; optionally pre-computed sleep (from Retry-After header).
    Retry {
        error: E,
        after: Option<Duration>,
    },
}

/// Parse a `Retry-After` header value (seconds, or HTTP-date). Returns None on
/// HTTP-date (we just fall back to backoff in that case — rare in practice).
pub fn parse_retry_after(value: &str) -> Option<Duration> {
    value.trim().parse::<u64>().ok().map(Duration::from_secs)
}

fn rand_jitter_ms(max: u64) -> u64 {
    use rand::Rng;
    if max == 0 {
        return 0;
    }
    rand::thread_rng().gen_range(0..max)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    #[tokio::test]
    async fn retries_then_succeeds() {
        let calls = Arc::new(AtomicU32::new(0));
        let calls2 = calls.clone();
        let result: Result<u32, &'static str> = with_retry(5, "test", move |_attempt| {
            let calls = calls2.clone();
            async move {
                let n = calls.fetch_add(1, Ordering::SeqCst) + 1;
                if n < 3 {
                    RetryOutcome::Retry {
                        error: "transient",
                        after: Some(Duration::from_millis(1)),
                    }
                } else {
                    RetryOutcome::Ok(n)
                }
            }
        })
        .await;
        assert_eq!(result, Ok(3));
        assert_eq!(calls.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn fatal_is_not_retried() {
        let calls = Arc::new(AtomicU32::new(0));
        let calls2 = calls.clone();
        let result: Result<u32, &'static str> = with_retry(5, "test", move |_| {
            let calls = calls2.clone();
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                RetryOutcome::Fatal("nope")
            }
        })
        .await;
        assert_eq!(result, Err("nope"));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn gives_up_after_max() {
        let calls = Arc::new(AtomicU32::new(0));
        let calls2 = calls.clone();
        let result: Result<u32, &'static str> = with_retry(3, "test", move |_| {
            let calls = calls2.clone();
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                RetryOutcome::Retry {
                    error: "still failing",
                    after: Some(Duration::from_millis(1)),
                }
            }
        })
        .await;
        assert_eq!(result, Err("still failing"));
        assert_eq!(calls.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn parses_retry_after_seconds() {
        assert_eq!(parse_retry_after("30"), Some(Duration::from_secs(30)));
        assert_eq!(parse_retry_after("  5 "), Some(Duration::from_secs(5)));
        assert_eq!(parse_retry_after("Wed, 21 Oct 2026 07:28:00 GMT"), None);
    }
}
