/// Owns AudioStream's startup discard and first-packet resynchronization policy.
/// Values and event ordering mirror the pinned Moonlight receive loop.
pub struct AudioStartupSync {
    packet_duration_ms: u32,
    packets_to_drop: u64,
    waiting_audio_ms: u64,
    first_receive_time_ms: u64,
    received_peer: bool,
}

impl AudioStartupSync {
    fn new(packet_duration_ms: u32, first_receive_time_ms: u64) -> Self {
        let duration = packet_duration_ms.max(1);
        Self {
            packet_duration_ms: duration,
            packets_to_drop: 500 / u64::from(duration),
            waiting_audio_ms: 0,
            first_receive_time_ms,
            received_peer: false,
        }
    }

    fn timeout(&mut self, poll_timeout_ms: u32) {
        if self.received_peer {
            // No queued packets remain after audio has started.
            self.packets_to_drop = 0;
        } else {
            self.waiting_audio_ms = self
                .waiting_audio_ms
                .saturating_add(u64::from(poll_timeout_ms));
        }
    }

    /// Returns Some(waited_ms) on the first packet only.
    fn first_packet(&mut self, now_ms: u64) -> Option<u32> {
        if self.received_peer {
            return None;
        }
        self.received_peer = true;
        if self.first_receive_time_ms != 0 {
            let elapsed = now_ms.saturating_sub(self.first_receive_time_ms);
            self.packets_to_drop = self
                .packets_to_drop
                .saturating_add(elapsed / u64::from(self.packet_duration_ms));
        }
        Some(self.waiting_audio_ms.min(u64::from(u32::MAX)) as u32)
    }

    /// Returns true while startup/resync packets should be discarded. Only
    /// packet type 97 consumes a slot, matching the original Opus-only count.
    fn should_drop(&mut self, packet_type: u8) -> bool {
        if self.packets_to_drop == 0 {
            return false;
        }
        if packet_type == 97 {
            self.packets_to_drop -= 1;
        }
        true
    }
}

#[no_mangle]
pub extern "C" fn pl_client_audio_sync_new(
    packet_duration_ms: u32,
    first_receive_time_ms: u64,
) -> *mut AudioStartupSync {
    Box::into_raw(Box::new(AudioStartupSync::new(
        packet_duration_ms,
        first_receive_time_ms,
    )))
}

#[no_mangle]
pub unsafe extern "C" fn pl_client_audio_sync_timeout(
    state: *mut AudioStartupSync,
    poll_timeout_ms: u32,
) {
    if let Some(state) = state.as_mut() {
        state.timeout(poll_timeout_ms);
    }
}

/// Returns -1 after the first packet, otherwise the pre-packet wait in ms.
#[no_mangle]
pub unsafe extern "C" fn pl_client_audio_sync_first_packet(
    state: *mut AudioStartupSync,
    now_ms: u64,
) -> i32 {
    state
        .as_mut()
        .and_then(|s| s.first_packet(now_ms))
        .map(|ms| ms.min(i32::MAX as u32) as i32)
        .unwrap_or(-1)
}

#[no_mangle]
pub unsafe extern "C" fn pl_client_audio_sync_should_drop(
    state: *mut AudioStartupSync,
    packet_type: u8,
) -> bool {
    state.as_mut().is_some_and(|s| s.should_drop(packet_type))
}

#[no_mangle]
pub unsafe extern "C" fn pl_client_audio_sync_pending_packets(
    state: *const AudioStartupSync,
) -> u64 {
    state.as_ref().map_or(0, |s| s.packets_to_drop)
}

#[no_mangle]
pub unsafe extern "C" fn pl_client_audio_sync_free(state: *mut AudioStartupSync) {
    if !state.is_null() {
        drop(Box::from_raw(state));
    }
}

#[cfg(test)]
mod tests {
    use super::AudioStartupSync;

    #[test]
    fn startup_discard_matches_500_ms_packet_count() {
        let mut sync = AudioStartupSync::new(10, 0);
        assert_eq!(sync.packets_to_drop, 50);
        assert!(sync.should_drop(97));
        assert_eq!(sync.packets_to_drop, 49);
        for _ in 0..49 {
            assert!(sync.should_drop(97));
        }
        assert!(!sync.should_drop(97));
    }

    #[test]
    fn first_packet_adds_startup_elapsed_to_resync_budget_once() {
        let mut sync = AudioStartupSync::new(10, 1_000);
        sync.timeout(100);
        sync.timeout(100);
        assert_eq!(sync.first_packet(1_250), Some(200));
        assert_eq!(sync.packets_to_drop, 75);
        assert_eq!(sync.first_packet(1_260), None);
    }

    #[test]
    fn post_start_timeout_clears_backlog_and_only_audio_payload_decrements() {
        let mut sync = AudioStartupSync::new(5, 0);
        assert!(sync.should_drop(96));
        assert_eq!(sync.packets_to_drop, 100);
        assert_eq!(sync.first_packet(10), Some(0));
        assert!(sync.should_drop(96));
        assert_eq!(sync.packets_to_drop, 100);
        assert!(sync.should_drop(97));
        assert_eq!(sync.packets_to_drop, 99);
        sync.timeout(100);
        assert_eq!(sync.packets_to_drop, 0);
        assert!(!sync.should_drop(97));
    }

    #[test]
    fn zero_duration_is_guarded_and_elapsed_time_saturates_before_start() {
        let mut sync = AudioStartupSync::new(0, u64::MAX);
        sync.timeout(u32::MAX);
        assert_eq!(sync.waiting_audio_ms, u64::from(u32::MAX));
        assert_eq!(sync.first_packet(0), Some(u32::MAX));
    }
}
