//! Android video depacketizer policy for choosing IDR vs. reference-invalidation wait.

pub const WAIT_FOR_IDR: u32 = 1;
pub const REQUEST_IDR: u32 = 2;
pub const WAIT_FOR_RFI: u32 = 4;

/// Select the wait mode after a dropped frame and apply the consecutive-drop limit.
/// Native C retains the IDR request, logging, and NAL-chain cleanup side effects.
#[no_mangle]
pub unsafe extern "C" fn pl_android_video_drop_frame_policy(
    strict_idr_wait: bool,
    idr_frame_processed: bool,
    already_waiting_for_idr: bool,
    consecutive_drops: *mut u32,
    drop_limit: u32,
) -> u32 {
    if consecutive_drops.is_null() {
        return 0;
    }
    let mut action = if strict_idr_wait || !idr_frame_processed || already_waiting_for_idr {
        WAIT_FOR_IDR
    } else {
        WAIT_FOR_RFI
    };
    let next = (*consecutive_drops).wrapping_add(1);
    if next == drop_limit {
        *consecutive_drops = 0;
        action |= WAIT_FOR_IDR | REQUEST_IDR;
    } else {
        *consecutive_drops = next;
    }
    action
}

#[cfg(test)]
mod tests {
    use super::*;

    fn old_c_policy(strict: bool, processed: bool, waiting_idr: bool,
                    count: u32, limit: u32) -> (u32, u32) {
        let mut next = count.wrapping_add(1);
        let mut action = if strict || !processed || waiting_idr { WAIT_FOR_IDR } else { WAIT_FOR_RFI };
        if next == limit {
            next = 0;
            action |= WAIT_FOR_IDR | REQUEST_IDR;
        }
        (action, next)
    }

    #[test]
    fn matches_previous_c_drop_policy_over_state_and_counter_edges() {
        let mut cases = 0usize;
        for strict in [false, true] {
            for processed in [false, true] {
                for waiting_idr in [false, true] {
                    for count in [0, 1, 118, 119, 120, 121, u32::MAX] {
                        for limit in [1, 120, 121] {
                            let (expected_action, expected_count) =
                                old_c_policy(strict, processed, waiting_idr, count, limit);
                            let mut actual_count = count;
                            let actual_action = unsafe {
                                pl_android_video_drop_frame_policy(
                                    strict, processed, waiting_idr, &mut actual_count, limit,
                                )
                            };
                            assert_eq!(actual_action, expected_action);
                            assert_eq!(actual_count, expected_count);
                            cases += 1;
                        }
                    }
                }
            }
        }
        assert_eq!(cases, 2 * 2 * 2 * 7 * 3);
    }

    #[test]
    fn reaches_exact_limit_once_then_resets_to_rfi_eligible_state() {
        let mut count = 118;
        let first = unsafe {
            pl_android_video_drop_frame_policy(false, true, false, &mut count, 120)
        };
        assert_eq!(first, WAIT_FOR_RFI);
        assert_eq!(count, 119);
        let second = unsafe {
            pl_android_video_drop_frame_policy(false, true, false, &mut count, 120)
        };
        assert_eq!(second, WAIT_FOR_RFI | WAIT_FOR_IDR | REQUEST_IDR);
        assert_eq!(count, 0);
    }
}
