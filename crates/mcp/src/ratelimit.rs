//! Sliding-window rate limiter: at most `limit` events in any rolling window.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Thread-safe sliding-window limiter. The limit is passed on every call so a change in the
/// configuration applies immediately.
#[derive(Debug)]
pub struct RateLimiter {
    window: Duration,
    events: Mutex<VecDeque<Instant>>,
}

impl RateLimiter {
    /// Limiter over a rolling `window`.
    pub fn new(window: Duration) -> Self {
        Self {
            window,
            events: Mutex::new(VecDeque::new()),
        }
    }

    /// One-minute window, as used for `rate_limit_per_minute`.
    pub fn per_minute() -> Self {
        Self::new(Duration::from_secs(60))
    }

    /// Record an event now. `Err` carries how long to wait before retrying.
    pub fn check(&self, limit: u32) -> Result<(), Duration> {
        self.check_at(limit, Instant::now())
    }

    /// Like [`check`](Self::check) with an explicit clock, for tests.
    pub fn check_at(&self, limit: u32, now: Instant) -> Result<(), Duration> {
        let mut events = match self.events.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        while let Some(&oldest) = events.front() {
            if now.saturating_duration_since(oldest) >= self.window {
                events.pop_front();
            } else {
                break;
            }
        }
        if events.len() >= limit as usize {
            let retry = events
                .front()
                .map(|&oldest| {
                    self.window
                        .saturating_sub(now.saturating_duration_since(oldest))
                })
                .unwrap_or(self.window);
            return Err(retry.max(Duration::from_secs(1)));
        }
        events.push_back(now);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allows_up_to_the_limit_then_blocks() {
        let rl = RateLimiter::per_minute();
        let t0 = Instant::now();
        for _ in 0..3 {
            assert!(rl.check_at(3, t0).is_ok());
        }
        assert!(rl.check_at(3, t0).is_err());
    }

    #[test]
    fn window_slides() {
        let rl = RateLimiter::new(Duration::from_secs(60));
        let t0 = Instant::now();
        assert!(rl.check_at(1, t0).is_ok());
        assert!(rl.check_at(1, t0 + Duration::from_secs(30)).is_err());
        assert!(rl.check_at(1, t0 + Duration::from_secs(61)).is_ok());
    }

    #[test]
    fn retry_after_reflects_the_oldest_event() {
        let rl = RateLimiter::new(Duration::from_secs(60));
        let t0 = Instant::now();
        assert!(rl.check_at(1, t0).is_ok());
        let wait = rl.check_at(1, t0 + Duration::from_secs(20)).unwrap_err();
        assert!(wait >= Duration::from_secs(39) && wait <= Duration::from_secs(41));
    }

    #[test]
    fn lowering_the_limit_applies_at_once() {
        let rl = RateLimiter::per_minute();
        let t0 = Instant::now();
        for _ in 0..5 {
            assert!(rl.check_at(10, t0).is_ok());
        }
        assert!(rl.check_at(5, t0).is_err());
    }

    #[test]
    fn zero_limit_blocks_everything() {
        let rl = RateLimiter::per_minute();
        assert!(rl.check(0).is_err());
    }
}
