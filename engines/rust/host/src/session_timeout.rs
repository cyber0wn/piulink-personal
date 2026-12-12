use std::time::{Duration, Instant};

pub use crate::engine_config::DEFAULT_PING_TIMEOUT;

#[derive(Clone, Copy, Debug)]
pub struct Deadline {
    started: Instant,
    timeout: Duration,
}

impl Deadline {
    pub fn new(timeout: Duration) -> Self {
        Self::at(Instant::now(), timeout)
    }

    pub fn at(started: Instant, timeout: Duration) -> Self {
        Self { started, timeout }
    }

    pub fn expired_at(self, now: Instant) -> bool {
        now.saturating_duration_since(self.started) >= self.timeout
    }

    pub fn remaining_at(self, now: Instant) -> Duration {
        self.timeout
            .saturating_sub(now.saturating_duration_since(self.started))
    }

    pub fn remaining(self) -> Duration {
        self.remaining_at(Instant::now())
    }

    pub fn expired(self) -> bool {
        self.expired_at(Instant::now())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_and_large_deadlines_are_bounded_without_u32_conversion() {
        let start = Instant::now();
        let immediate = Deadline::at(start, Duration::ZERO);
        assert!(immediate.expired_at(start));

        let long = Deadline::at(start, Duration::from_millis(u64::from(u32::MAX) + 100));
        assert!(!long.expired_at(start + Duration::from_millis(u32::MAX as u64)));
        assert_eq!(
            long.remaining_at(start + Duration::from_millis(u32::MAX as u64)),
            Duration::from_millis(100)
        );
        assert!(long.expired_at(start + Duration::from_millis(u64::from(u32::MAX) + 100)));
    }

    #[test]
    fn each_session_wait_keeps_its_own_start_time() {
        let start = Instant::now();
        let rtsp = Deadline::at(start, Duration::from_secs(10));
        let audio = Deadline::at(start + Duration::from_secs(3), Duration::from_secs(10));
        assert!(rtsp.expired_at(start + Duration::from_secs(10)));
        assert!(!audio.expired_at(start + Duration::from_secs(10)));
        assert!(audio.expired_at(start + Duration::from_secs(13)));
    }
}
