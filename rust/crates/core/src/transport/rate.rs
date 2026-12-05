//! Rate limit: a token bucket that allows `capacity` operations per `period`
//! and refills evenly. A platform declares its limits; the kit enforces them.

use std::sync::Mutex;
use std::time::{Duration, Instant};

pub struct RateLimit {
    capacity: f64,
    per_second: f64,
    state: Mutex<(f64, Instant)>,
}

impl RateLimit {
    pub fn new(capacity: u32, period: Duration) -> Self {
        let capacity = f64::from(capacity.max(1));
        Self {
            capacity,
            per_second: capacity / period.as_secs_f64().max(f64::EPSILON),
            state: Mutex::new((capacity, Instant::now())),
        }
    }

    /// Take one token now, or return how long to wait for it.
    pub fn try_acquire(&self) -> Result<(), Duration> {
        let mut state = self.state.lock().expect("rate limit lock poisoned");
        let now = Instant::now();
        let (tokens, at) = *state;
        let tokens =
            (tokens + now.duration_since(at).as_secs_f64() * self.per_second).min(self.capacity);
        if tokens >= 1.0 {
            *state = (tokens - 1.0, now);
            Ok(())
        } else {
            *state = (tokens, now);
            Err(Duration::from_secs_f64((1.0 - tokens) / self.per_second))
        }
    }

    /// Wait until a token is free, then take it.
    pub async fn acquire(&self) {
        while let Err(wait) = self.try_acquire() {
            tokio::time::sleep(wait).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bucket_allows_its_capacity_then_names_the_wait() {
        let limit = RateLimit::new(3, Duration::from_secs(30));
        for _ in 0..3 {
            assert!(limit.try_acquire().is_ok());
        }
        let wait = limit.try_acquire().unwrap_err();
        assert!(wait > Duration::from_secs(9) && wait <= Duration::from_secs(10));
    }

    #[tokio::test]
    async fn acquire_waits_for_the_refill() {
        let limit = RateLimit::new(1, Duration::from_millis(50));
        limit.acquire().await;
        let start = Instant::now();
        limit.acquire().await;
        assert!(start.elapsed() >= Duration::from_millis(40));
    }
}
