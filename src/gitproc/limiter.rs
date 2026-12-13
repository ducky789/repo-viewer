//! Concurrency limit for HTTP-side git subprocesses (SPEC §9.4).

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// How long a request waits for a free slot before giving up with 503.
pub const ACQUIRE_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone)]
pub struct Limiter {
    semaphore: Arc<Semaphore>,
    timeout: Duration,
}

#[derive(Debug, thiserror::Error)]
#[error("too many concurrent git processes")]
pub struct Busy;

impl Limiter {
    pub fn new(max_concurrent: usize) -> Limiter {
        Self::with_timeout(max_concurrent, ACQUIRE_TIMEOUT)
    }

    pub fn with_timeout(max_concurrent: usize, timeout: Duration) -> Limiter {
        Limiter {
            semaphore: Arc::new(Semaphore::new(max_concurrent)),
            timeout,
        }
    }

    /// Wait for a slot. The slot is released when the permit is dropped.
    pub async fn acquire(&self) -> Result<OwnedSemaphorePermit, Busy> {
        match tokio::time::timeout(self.timeout, self.semaphore.clone().acquire_owned()).await {
            Ok(Ok(permit)) => Ok(permit),
            _ => Err(Busy),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn times_out_when_full() {
        let limiter = Limiter::with_timeout(1, Duration::from_millis(20));
        let first = limiter.acquire().await.unwrap();
        assert!(limiter.acquire().await.is_err());
        drop(first);
        assert!(limiter.acquire().await.is_ok());
    }
}
