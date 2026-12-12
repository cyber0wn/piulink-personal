use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Per-stream owner of the two video receive deadlines in VideoStream.c.
/// `PltGetMillis()` supplies a monotonic millisecond clock on Windows.
pub struct VideoReceiveState {
    timeout_ms: u64,
    waiting_for_first_packet_ms: AtomicU64,
    first_packet_seen: AtomicBool,
    first_packet_at_ms: AtomicU64,
    full_frame_received: AtomicBool,
}

impl VideoReceiveState {
    fn new(timeout_ms: u32) -> Self {
        Self {
            timeout_ms: u64::from(timeout_ms),
            waiting_for_first_packet_ms: AtomicU64::new(0),
            first_packet_seen: AtomicBool::new(false),
            first_packet_at_ms: AtomicU64::new(0),
            full_frame_received: AtomicBool::new(false),
        }
    }

    fn poll_timeout(&self, poll_ms: u32) -> bool {
        if self.first_packet_seen.load(Ordering::Acquire) {
            return false;
        }
        let waited = self
            .waiting_for_first_packet_ms
            .fetch_add(u64::from(poll_ms), Ordering::AcqRel)
            .saturating_add(u64::from(poll_ms));
        waited >= self.timeout_ms
    }

    /// Returns Some(waited_ms) only for the first packet in this stream.
    fn first_packet(&self, now_ms: u64) -> Option<u32> {
        if self.first_packet_seen.load(Ordering::Acquire) {
            return None;
        }
        // The receive thread is the sole writer. Publish the seen flag only
        // after the timestamp is visible to readers.
        self.first_packet_at_ms.store(now_ms, Ordering::Relaxed);
        self.first_packet_seen.store(true, Ordering::Release);
        Some(
            self.waiting_for_first_packet_ms
                .load(Ordering::Acquire)
                .min(u64::from(u32::MAX)) as u32,
        )
    }

    fn frame_received(&self) {
        self.full_frame_received.store(true, Ordering::Release);
    }

    fn no_frame_expired(&self, get_now_ms: impl FnOnce() -> u64) -> bool {
        if !self.first_packet_seen.load(Ordering::Acquire)
            || self.full_frame_received.load(Ordering::Acquire)
        {
            return false;
        }
        get_now_ms().saturating_sub(self.first_packet_at_ms.load(Ordering::Acquire))
            >= self.timeout_ms
    }
}

#[no_mangle]
pub extern "C" fn pl_video_receive_state_new(timeout_ms: u32) -> *mut VideoReceiveState {
    Box::into_raw(Box::new(VideoReceiveState::new(timeout_ms)))
}

/// Returns true once the pre-packet timeout is reached.
#[no_mangle]
pub unsafe extern "C" fn pl_video_receive_poll_timeout(
    state: *const VideoReceiveState,
    poll_ms: u32,
) -> bool {
    state
        .as_ref()
        .is_some_and(|state| state.poll_timeout(poll_ms))
}

/// Returns -1 after the first packet, otherwise the accumulated wait in ms.
#[no_mangle]
pub unsafe extern "C" fn pl_video_receive_first_packet(
    state: *const VideoReceiveState,
    now_ms: u64,
) -> i32 {
    state
        .as_ref()
        .and_then(|state| state.first_packet(now_ms))
        .map(|waited| waited.min(i32::MAX as u32) as i32)
        .unwrap_or(-1)
}

#[no_mangle]
pub unsafe extern "C" fn pl_video_receive_frame_complete(state: *const VideoReceiveState) {
    if let Some(state) = state.as_ref() {
        state.frame_received();
    }
}

#[no_mangle]
pub unsafe extern "C" fn pl_video_receive_no_frame_expired(
    state: *const VideoReceiveState,
    get_now_ms: Option<unsafe extern "C" fn() -> u64>,
) -> bool {
    match (state.as_ref(), get_now_ms) {
        (Some(state), Some(get_now_ms)) => state.no_frame_expired(|| get_now_ms()),
        _ => false,
    }
}

#[no_mangle]
pub unsafe extern "C" fn pl_video_receive_has_first_packet(
    state: *const VideoReceiveState,
) -> bool {
    state
        .as_ref()
        .is_some_and(|state| state.first_packet_seen.load(Ordering::Acquire))
}

#[no_mangle]
pub unsafe extern "C" fn pl_video_receive_state_free(state: *mut VideoReceiveState) {
    if !state.is_null() {
        drop(Box::from_raw(state));
    }
}

#[cfg(test)]
mod tests {
    use super::VideoReceiveState;

    #[test]
    fn no_traffic_deadline_counts_receive_poll_timeouts() {
        let state = VideoReceiveState::new(10_000);
        for _ in 0..99 {
            assert!(!state.poll_timeout(100));
        }
        assert!(state.poll_timeout(100));
    }

    #[test]
    fn first_packet_starts_full_frame_deadline_even_at_monotonic_zero() {
        let state = VideoReceiveState::new(10_000);
        assert_eq!(state.first_packet(0), Some(0));
        assert!(!state.no_frame_expired(|| 0));
        assert!(!state.no_frame_expired(|| 9_999));
        assert!(state.no_frame_expired(|| 10_000));
        assert_eq!(state.first_packet(10_000), None);
    }

    #[test]
    fn successful_frame_suppresses_no_frame_deadline_and_new_state_resets() {
        let old = VideoReceiveState::new(100);
        old.first_packet(50);
        old.frame_received();
        let mut sampled = false;
        assert!(!old.no_frame_expired(|| {
            sampled = true;
            1_000
        }));
        assert!(!sampled, "accepted keyframe must suppress clock sampling");

        let fresh = VideoReceiveState::new(100);
        assert!(!fresh.no_frame_expired(|| 1_000));
        assert!(!fresh.poll_timeout(99));
        assert!(fresh.poll_timeout(1));
    }

    #[test]
    fn first_packet_reports_only_pre_packet_receive_wait() {
        let state = VideoReceiveState::new(300);
        assert!(!state.poll_timeout(75));
        assert!(!state.poll_timeout(75));
        assert_eq!(state.first_packet(500), Some(150));
        assert!(!state.poll_timeout(100));
    }

    #[test]
    fn deadline_does_not_sample_clock_before_first_packet() {
        let state = VideoReceiveState::new(100);
        let mut sampled = false;
        assert!(!state.no_frame_expired(|| {
            sampled = true;
            100
        }));
        assert!(!sampled);
    }
}
