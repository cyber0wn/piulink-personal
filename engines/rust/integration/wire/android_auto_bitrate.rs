//! Android initial video budget and VPN-invite handshake cap.

pub const ROUTE_LOCAL: i32 = 0;
pub const ROUTE_METERED: i32 = 1;
pub const TUNING_BALANCED: i32 = 0;
pub const TUNING_QUALITY: i32 = 1;
pub const TUNING_STABLE: i32 = 2;
pub const MIN_BITRATE_KBPS: i32 = 3_000;
const MAX_BITRATE_KBPS: i32 = 150_000;
pub const FEEDBACK_STATE_BYTES: usize = 88;

#[derive(Clone, Copy, Default)]
struct FeedbackState {
    encoder_ceiling: i32,
    lossy_windows: i32,
    clean_windows: i32,
    next_change_ms: i64,
    last_increase_ms: i64,
    recovery_delay: i32,
    watch_vpn_delay: bool,
    startup_budget: i32,
    bandwidth_budget: i32,
    probing_startup: bool,
    hold_quality_on_loss: bool,
    clean_samples_needed: i32,
    last_sample_ms: i64,
    baseline_rtt: f64,
    rtt_samples: i32,
    previous_rtt: i32,
    older_rtt: i32,
    delayed_windows: i32,
    clear_windows: i32,
    delay_reduction_applied: bool,
}

fn read_i32(bytes: &[u8], at: usize) -> i32 {
    i32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}
fn read_i64(bytes: &[u8], at: usize) -> i64 {
    i64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
}
fn write_i32(bytes: &mut [u8], at: usize, value: i32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}
fn write_i64(bytes: &mut [u8], at: usize, value: i64) {
    bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
}

impl FeedbackState {
    fn decode(b: &[u8]) -> Self {
        Self {
            encoder_ceiling: read_i32(b, 0),
            lossy_windows: read_i32(b, 4),
            clean_windows: read_i32(b, 8),
            next_change_ms: read_i64(b, 12),
            last_increase_ms: read_i64(b, 20),
            recovery_delay: read_i32(b, 28),
            watch_vpn_delay: b[32] & 1 != 0,
            startup_budget: read_i32(b, 36),
            bandwidth_budget: read_i32(b, 40),
            probing_startup: b[32] & 2 != 0,
            hold_quality_on_loss: b[32] & 4 != 0,
            clean_samples_needed: read_i32(b, 44),
            last_sample_ms: read_i64(b, 48),
            baseline_rtt: f64::from_bits(read_i64(b, 56) as u64),
            rtt_samples: read_i32(b, 64),
            previous_rtt: read_i32(b, 68),
            older_rtt: read_i32(b, 72),
            delayed_windows: read_i32(b, 76),
            clear_windows: read_i32(b, 80),
            delay_reduction_applied: b[32] & 8 != 0,
        }
    }
    fn encode(self, b: &mut [u8]) {
        b.fill(0);
        write_i32(b, 0, self.encoder_ceiling);
        write_i32(b, 4, self.lossy_windows);
        write_i32(b, 8, self.clean_windows);
        write_i64(b, 12, self.next_change_ms);
        write_i64(b, 20, self.last_increase_ms);
        write_i32(b, 28, self.recovery_delay);
        b[32] = (self.watch_vpn_delay as u8)
            | ((self.probing_startup as u8) << 1)
            | ((self.hold_quality_on_loss as u8) << 2)
            | ((self.delay_reduction_applied as u8) << 3);
        write_i32(b, 36, self.startup_budget);
        write_i32(b, 40, self.bandwidth_budget);
        write_i32(b, 44, self.clean_samples_needed);
        write_i64(b, 48, self.last_sample_ms);
        write_i64(b, 56, self.baseline_rtt.to_bits() as i64);
        write_i32(b, 64, self.rtt_samples);
        write_i32(b, 68, self.previous_rtt);
        write_i32(b, 72, self.older_rtt);
        write_i32(b, 76, self.delayed_windows);
        write_i32(b, 80, self.clear_windows);
    }
}

#[no_mangle]
pub unsafe extern "C" fn pl_android_auto_bitrate_feedback_init(
    state: *mut u8,
    len: usize,
    watch_vpn_delay: bool,
    startup_budget: i32,
    bandwidth_budget: i32,
    hold_quality_on_loss: bool,
) -> bool {
    if state.is_null() || len != FEEDBACK_STATE_BYTES {
        return false;
    }
    let probing_startup = startup_budget < bandwidth_budget;
    let s = FeedbackState {
        watch_vpn_delay,
        startup_budget,
        bandwidth_budget,
        probing_startup,
        hold_quality_on_loss,
        last_increase_ms: -1,
        last_sample_ms: -1,
        ..FeedbackState::default()
    };
    s.encode(std::slice::from_raw_parts_mut(state, len));
    true
}

#[no_mangle]
pub unsafe extern "C" fn pl_android_auto_bitrate_feedback_step(
    state: *mut u8,
    len: usize,
    applied: i32,
    received: i32,
    lost: i32,
    frames: i32,
    rtt_ms: i32,
    now_ms: i64,
) -> i32 {
    if state.is_null() || len != FEEDBACK_STATE_BYTES {
        return 0;
    }
    let bytes = std::slice::from_raw_parts_mut(state, len);
    let mut s = FeedbackState::decode(bytes);
    let result = feedback_step(&mut s, applied, received, lost, frames, rtt_ms, now_ms);
    s.encode(bytes);
    result
}

fn feedback_step(
    s: &mut FeedbackState,
    applied: i32,
    received: i32,
    lost: i32,
    frames: i32,
    rtt_ms: i32,
    now_ms: i64,
) -> i32 {
    if applied <= 0 {
        return 0;
    }
    if s.encoder_ceiling == 0 {
        s.encoder_ceiling = applied;
        if s.startup_budget < s.bandwidth_budget {
            s.encoder_ceiling = (i64::from(s.bandwidth_budget).min(
                i64::from(applied) * i64::from(s.bandwidth_budget)
                    / i64::from(s.startup_budget.max(1)),
            )) as i32;
        }
    }
    if s.last_sample_ms >= 0 && now_ms.wrapping_sub(s.last_sample_ms) > 2500 {
        s.clean_windows = 0;
        s.lossy_windows = 0;
        s.delayed_windows = 0;
        s.clear_windows = 0;
    }
    s.last_sample_ms = now_ms;
    if s.hold_quality_on_loss && lost > 0 && lost <= frames {
        s.clean_samples_needed = 3;
        s.clean_windows = 0;
        s.lossy_windows = 0;
        s.delayed_windows = 0;
        s.clear_windows = 0;
        s.probing_startup = false;
        return 0;
    }
    let sparse_loss = s.startup_budget < s.bandwidth_budget
        && frames < 8
        && lost >= 2
        && lost.wrapping_mul(4) >= frames;
    // When severe downlink congestion/rate-limiting prevents any complete frame
    // from being reassembled (0 received kbps, 100% frame loss), still step down
    // bitrate instead of stalling permanently at the startup ceiling.
    let severe_stall = frames >= 2 && lost == frames && received == 0;
    if (frames < 8 && !sparse_loss && !severe_stall)
        || lost < 0
        || lost > frames
        || (received <= 0 && !severe_stall)
    {
        s.lossy_windows = 0;
        s.clean_windows = 0;
        s.delayed_windows = 0;
        s.clear_windows = 0;
        return 0;
    }
    let loss = lost as f32 / frames as f32;
    if s.clean_samples_needed > 0 {
        s.clean_samples_needed = s.clean_samples_needed.wrapping_sub(1);
        return 0;
    }
    s.lossy_windows = if loss >= 0.03 {
        s.lossy_windows.wrapping_add(1)
    } else {
        0
    };
    let carrying_video = (received as f32) >= (applied as f32) * 0.55_f32;
    let elevated = sustained_queue_delay(s, rtt_ms, carrying_video);
    if loss >= 0.03 || elevated || applied >= s.encoder_ceiling {
        s.probing_startup = false;
    }
    let fast_probe = s.probing_startup && rtt_ms > 0 && rtt_ms < 200;
    let recovery_windows = if rtt_ms >= 200 {
        18
    } else if fast_probe {
        4
    } else {
        10
    };
    s.clean_windows = if lost == 0 && carrying_video && !elevated {
        s.clean_windows.wrapping_add(1)
    } else {
        0
    };
    if now_ms < s.next_change_ms {
        return 0;
    }
    let target;
    if loss >= 0.10 || s.lossy_windows >= 2 {
        target = (750.min(s.encoder_ceiling))
            .max(applied.wrapping_mul(if loss >= 0.10 { 55 } else { 80 }) / 100);
        if s.last_increase_ms >= 0 && now_ms.wrapping_sub(s.last_increase_ms) < 15_000 {
            s.recovery_delay = s.recovery_delay.wrapping_add(10).min(40);
        }
        s.last_increase_ms = -1;
        if elevated {
            s.delay_reduction_applied = true;
        }
    } else if s.delayed_windows >= 3 && !s.delay_reduction_applied {
        target = 750
            .min(s.encoder_ceiling)
            .max(applied.wrapping_mul(80) / 100);
        s.delay_reduction_applied = true;
        s.last_increase_ms = -1;
    } else if s.clean_windows >= recovery_windows + s.recovery_delay {
        target = s
            .encoder_ceiling
            .min(applied.wrapping_add(200.max(applied / (if fast_probe { 3 } else { 6 }))));
        if target > applied {
            if s.last_increase_ms >= 0 {
                s.recovery_delay = s.recovery_delay.wrapping_sub(10).max(0);
            }
            s.last_increase_ms = now_ms;
        }
    } else {
        return 0;
    };
    if target == applied {
        return 0;
    }
    s.next_change_ms = now_ms.wrapping_add(4000);
    s.lossy_windows = 0;
    s.clean_windows = 0;
    target
}

fn sustained_queue_delay(s: &mut FeedbackState, rtt_ms: i32, carrying_video: bool) -> bool {
    if !s.watch_vpn_delay || rtt_ms <= 0 {
        s.delayed_windows = 0;
        s.clear_windows = 0;
        return false;
    }
    let elevated =
        s.rtt_samples >= 3 && rtt_ms as f64 > s.baseline_rtt + 25f64.max(s.baseline_rtt * 0.5);
    if s.rtt_samples >= 2 {
        let middle = s
            .older_rtt
            .min(s.previous_rtt)
            .max(rtt_ms.min(s.older_rtt.max(s.previous_rtt)));
        if s.baseline_rtt == 0.0 || (middle as f64) < s.baseline_rtt {
            s.baseline_rtt = middle as f64;
        } else {
            s.baseline_rtt += ((middle as f64 - s.baseline_rtt) * 0.04).min(1.0);
        }
    }
    s.older_rtt = s.previous_rtt;
    s.previous_rtt = rtt_ms;
    if s.rtt_samples < 3 {
        s.rtt_samples += 1;
    }
    s.delayed_windows = if elevated && carrying_video {
        s.delayed_windows.wrapping_add(1)
    } else {
        0
    };
    s.clear_windows = if elevated {
        0
    } else {
        s.clear_windows.wrapping_add(1)
    };
    if s.clear_windows >= 3 {
        s.delay_reduction_applied = false;
    }
    elevated
}

#[cfg(test)]
mod feedback_tests {
    use super::*;

    fn make_state(
        vpn: bool,
        startup: i32,
        bandwidth: i32,
        hold: bool,
    ) -> [u8; FEEDBACK_STATE_BYTES] {
        let mut bytes = [0; FEEDBACK_STATE_BYTES];
        unsafe {
            assert!(pl_android_auto_bitrate_feedback_init(
                bytes.as_mut_ptr(),
                bytes.len(),
                vpn,
                startup,
                bandwidth,
                hold
            ));
        }
        bytes
    }

    fn observe(
        bytes: &mut [u8; FEEDBACK_STATE_BYTES],
        applied: i32,
        received: i32,
        lost: i32,
        frames: i32,
        rtt: i32,
        now: i64,
    ) -> i32 {
        unsafe {
            pl_android_auto_bitrate_feedback_step(
                bytes.as_mut_ptr(),
                bytes.len(),
                applied,
                received,
                lost,
                frames,
                rtt,
                now,
            )
        }
    }

    #[test]
    fn serialized_vpn_probe_respects_startup_share_and_clean_window_timing() {
        let mut s = make_state(true, 4_000, 14_000, false);
        let mut applied = 3_000;
        for sec in 0..30 {
            let target = observe(&mut s, applied, applied, 0, 60, 25, sec * 1_000);
            if target > 0 {
                applied = target;
            }
            if sec == 3 {
                assert_eq!(applied, 4_000);
            }
        }
        assert_eq!(applied, 10_500);
    }

    #[test]
    fn sparse_loss_cuts_rate_and_requires_fast_probe_cooldown() {
        let mut s = make_state(true, 4_000, 14_000, false);
        assert_eq!(observe(&mut s, 3_000, 200, 0, 3, 50, 0), 0);
        let reduced = observe(&mut s, 3_000, 200, 3, 7, 180, 1_000);
        assert_eq!(reduced, 1_650);
        for sec in 2..11 {
            assert_eq!(observe(&mut s, reduced, reduced, 0, 60, 50, sec * 1_000), 0);
        }
        assert_eq!(observe(&mut s, reduced, reduced, 0, 60, 50, 11_000), 1_925);
    }

    #[test]
    fn hold_quality_loss_and_vpn_delay_policy_keep_their_independent_state() {
        let mut hold = make_state(true, 4_000, 14_000, true);
        for sec in 0..30 {
            assert_eq!(observe(&mut hold, 2_708, 800, 16, 60, 180, sec * 1_000), 0);
        }
        for sec in 30..42 {
            assert_eq!(observe(&mut hold, 2_708, 2_600, 0, 60, 30, sec * 1_000), 0);
        }
        assert!(observe(&mut hold, 2_708, 2_600, 0, 60, 30, 42_000) > 2_708);

        let mut delay = make_state(true, 0, 0, false);
        for sec in 0..3 {
            assert_eq!(observe(&mut delay, 8_000, 7_500, 0, 60, 40, sec * 1_000), 0);
        }
        for (sec, rtt) in [(3, 120), (4, 130), (5, 125)] {
            let target = observe(&mut delay, 8_000, 7_500, 0, 60, rtt, sec * 1_000);
            assert_eq!(target, if sec == 5 { 6_400 } else { 0 });
        }
    }

    #[test]
    fn interruption_and_invalid_feedback_do_not_advance_the_policy() {
        let mut state = make_state(true, 4_000, 14_000, false);
        assert_eq!(observe(&mut state, 3_000, 0, 0, 60, 40, 0), 0);
        assert_eq!(observe(&mut state, 3_000, 3_000, -1, 60, 40, 1_000), 0);
        assert_eq!(observe(&mut state, 3_000, 3_000, 0, 0, 40, 2_000), 0);
        assert_eq!(observe(&mut state, 3_000, 3_000, 0, 60, 40, 3_000), 0);
        assert_eq!(observe(&mut state, 3_000, 3_000, 0, 60, 40, 6_001), 0);
    }

    #[test]
    fn vpn_rtt_baseline_rises_by_at_most_one_millisecond_per_sample() {
        let mut state = FeedbackState {
            watch_vpn_delay: true,
            rtt_samples: 3,
            previous_rtt: 60,
            older_rtt: 30,
            baseline_rtt: 30.0,
            ..FeedbackState::default()
        };
        sustained_queue_delay(&mut state, 60, true);
        assert_eq!(state.baseline_rtt, 31.0);
    }
}

/// Return the ceiling budget in the high 32 bits and handshake selection in the low 32 bits.
#[no_mangle]
pub extern "C" fn pl_android_auto_bitrate_startup(
    route: i32,
    width: i32,
    height: i32,
    fps: i32,
    downstream_estimate_kbps: i32,
    save_data_on_metered: bool,
    tuning: i32,
    vpn_invite: bool,
) -> u64 {
    let pixels_per_second = i64::from(width.max(1))
        .wrapping_mul(i64::from(height.max(1)))
        .wrapping_mul(i64::from(fps.max(1)));
    let base = if pixels_per_second >= 3840_i64 * 2160 * 60 {
        60_000
    } else if pixels_per_second >= 2560_i64 * 1440 * 60 {
        45_000
    } else if pixels_per_second >= 1920_i64 * 1080 * 60 {
        30_000
    } else {
        20_000
    };

    let local = route == ROUTE_LOCAL;
    let metered = route == ROUTE_METERED;
    let mut target = if local { base } else { 8_000 };
    match tuning {
        TUNING_QUALITY => target = if local { target * 125 / 100 } else { 14_000 },
        TUNING_STABLE => target = target * 75 / 100,
        _ => {}
    }
    if local && downstream_estimate_kbps > 0 {
        let network_budget = i64::from(downstream_estimate_kbps) * 70 / 100;
        target = i64::from(target).min(network_budget) as i32;
    }
    if metered && save_data_on_metered {
        target = target.min(10_000);
    }
    let ceiling =
        (target.clamp(MIN_BITRATE_KBPS, MAX_BITRATE_KBPS) / 500 * 500).max(MIN_BITRATE_KBPS);
    let selected = if vpn_invite {
        ceiling.min(4_000_i32.min(ceiling / 2).max(MIN_BITRATE_KBPS))
    } else {
        ceiling
    };
    ((ceiling as u64) << 32) | selected as u32 as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn budgets(
        route: i32,
        width: i32,
        height: i32,
        fps: i32,
        downstream: i32,
        saving: bool,
        tuning: i32,
        vpn: bool,
    ) -> (i32, i32) {
        let result = pl_android_auto_bitrate_startup(
            route, width, height, fps, downstream, saving, tuning, vpn,
        );
        ((result >> 32) as i32, result as u32 as i32)
    }

    #[test]
    fn preserves_existing_route_resolution_tuning_and_handshake_cases() {
        assert_eq!(
            budgets(
                ROUTE_LOCAL,
                1920,
                1080,
                60,
                100_000,
                false,
                TUNING_BALANCED,
                false
            ),
            (30_000, 30_000)
        );
        assert_eq!(
            budgets(
                ROUTE_LOCAL,
                3840,
                2160,
                60,
                20_000,
                false,
                TUNING_BALANCED,
                false
            ),
            (14_000, 14_000)
        );
        assert_eq!(
            budgets(
                ROUTE_LOCAL,
                3840,
                2160,
                60,
                0,
                false,
                TUNING_BALANCED,
                false
            ),
            (60_000, 60_000)
        );
        assert_eq!(
            budgets(2, 3840, 2160, 60, 1_000_000, false, TUNING_BALANCED, false),
            (8_000, 8_000)
        );
        assert_eq!(
            budgets(2, 3840, 2160, 60, 0, false, TUNING_QUALITY, false),
            (14_000, 14_000)
        );
        assert_eq!(
            budgets(
                ROUTE_METERED,
                1920,
                1080,
                60,
                100_000,
                true,
                TUNING_QUALITY,
                false
            ),
            (10_000, 10_000)
        );
        assert_eq!(
            budgets(
                ROUTE_METERED,
                1920,
                1080,
                60,
                100_000,
                false,
                TUNING_STABLE,
                false
            ),
            (6_000, 6_000)
        );
        assert_eq!(
            budgets(2, 1920, 1080, 60, 0, false, TUNING_QUALITY, true),
            (14_000, 4_000)
        );
        assert_eq!(
            budgets(
                ROUTE_METERED,
                1920,
                1080,
                60,
                100_000,
                false,
                TUNING_STABLE,
                true
            ),
            (6_000, 3_000)
        );
        assert_eq!(
            budgets(2, 1280, 720, 30, 0, false, TUNING_STABLE, true),
            (6_000, 3_000)
        );
        assert_eq!(
            budgets(ROUTE_LOCAL, 1, 1, 1, 1, false, TUNING_BALANCED, true),
            (3_000, 3_000)
        );
    }

    #[test]
    fn high_downstream_estimate_keeps_the_lan_video_budget() {
        for estimate in [i32::MAX / 70, i32::MAX / 70 + 1, i32::MAX] {
            assert_eq!(
                budgets(
                    ROUTE_LOCAL,
                    3840,
                    2160,
                    60,
                    estimate,
                    false,
                    TUNING_BALANCED,
                    false
                ),
                (60_000, 60_000),
                "downstream estimate: {estimate} kbps"
            );
        }
    }

    #[test]
    fn keeps_dimension_clamping_and_tuning_fallback() {
        assert_eq!(
            budgets(ROUTE_LOCAL, 0, -1, 0, 0, false, TUNING_BALANCED, false),
            (20_000, 20_000)
        );
        assert_eq!(
            budgets(
                2,
                i32::MAX,
                i32::MAX,
                i32::MAX,
                0,
                false,
                TUNING_BALANCED,
                false
            ),
            (8_000, 8_000)
        );
        assert_eq!(
            budgets(2, 3840, 2160, 60, 0, false, 99, false),
            (8_000, 8_000)
        );
    }
}
