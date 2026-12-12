//! Android speculative RFI mode policy for reordered video packets.

pub const NO_CHANGE: i32 = 0;
pub const LEFT_SPECULATIVE_MODE: i32 = 1;
pub const ENTERED_SPECULATIVE_MODE: i32 = 2;
const COOLDOWN_MS: u32 = 300_000;

/// Update the Android video queue's RFI mode after an accepted media packet.
/// The queue owns the state storage; this Rust policy owns its transitions.
#[no_mangle]
pub unsafe extern "C" fn pl_android_video_rfi_packet(
    received_oos: *mut bool,
    last_oos_timestamp: *mut u32,
    presentation_timestamp: u32,
    out_of_sequence: bool,
    fec_recovery: bool,
) -> i32 {
    if received_oos.is_null() || last_oos_timestamp.is_null() || fec_recovery {
        return NO_CHANGE;
    }
    if out_of_sequence {
        *last_oos_timestamp = presentation_timestamp;
        if !*received_oos {
            *received_oos = true;
            return LEFT_SPECULATIVE_MODE;
        }
    } else if *received_oos
        && presentation_timestamp > (*last_oos_timestamp).wrapping_add(COOLDOWN_MS)
    {
        *received_oos = false;
        return ENTERED_SPECULATIVE_MODE;
    }
    NO_CHANGE
}

/// A complete frame after speculative loss prediction proves the prediction was too early.
#[no_mangle]
pub unsafe extern "C" fn pl_android_video_rfi_correct_prediction(
    reported_loss: bool,
    received_oos: *mut bool,
    last_oos_timestamp: *mut u32,
    frame_timestamp: u32,
) -> bool {
    if !reported_loss || received_oos.is_null() || last_oos_timestamp.is_null() || *received_oos {
        return false;
    }
    *received_oos = true;
    *last_oos_timestamp = frame_timestamp;
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enters_and_exits_speculative_mode_with_strict_cooldown_boundary() {
        let mut active = false;
        let mut last = 0;
        unsafe {
            assert_eq!(pl_android_video_rfi_packet(&mut active, &mut last, 100, true, false), LEFT_SPECULATIVE_MODE);
            assert!(active);
            assert_eq!(last, 100);
            assert_eq!(pl_android_video_rfi_packet(&mut active, &mut last, 200, true, false), NO_CHANGE);
            assert_eq!(last, 200);
            assert_eq!(pl_android_video_rfi_packet(&mut active, &mut last, 300_200, false, false), NO_CHANGE);
            assert!(active);
            assert_eq!(pl_android_video_rfi_packet(&mut active, &mut last, 300_201, false, false), ENTERED_SPECULATIVE_MODE);
            assert!(!active);
        }
    }

    #[test]
    fn ignores_recovered_packets_and_corrects_a_false_loss_prediction() {
        let mut active = false;
        let mut last = 7;
        unsafe {
            assert_eq!(pl_android_video_rfi_packet(&mut active, &mut last, 99, true, true), NO_CHANGE);
            assert!(!active);
            assert_eq!(last, 7);
            assert!(pl_android_video_rfi_correct_prediction(true, &mut active, &mut last, 123));
            assert!(active);
            assert_eq!(last, 123);
            assert!(!pl_android_video_rfi_correct_prediction(true, &mut active, &mut last, 456));
            assert_eq!(last, 123);
            active = false;
            assert!(!pl_android_video_rfi_correct_prediction(false, &mut active, &mut last, 789));
            assert!(!active);
        }
    }

    #[test]
    fn keeps_unsigned_timestamp_wrap_behavior_from_c() {
        let mut active = true;
        let mut last = u32::MAX - 2;
        unsafe {
            assert_eq!(pl_android_video_rfi_packet(&mut active, &mut last, 1, false, false), NO_CHANGE);
            assert!(active);
            assert_eq!(pl_android_video_rfi_packet(&mut active, &mut last, 300_001, false, false), ENTERED_SPECULATIVE_MODE);
            assert!(!active);
        }
    }
}
