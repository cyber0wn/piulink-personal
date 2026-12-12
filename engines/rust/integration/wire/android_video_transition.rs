//! Android RTP video frame/FEC-block transition policy.
//! Native C keeps packet parsing and ownership of the queued allocations.

pub const REJECT_OLD_BLOCK: i32 = 0;
pub const CONTINUE_BLOCK: i32 = 1;
pub const START_BLOCK: i32 = 2;
pub const SKIP_MISSED_MULTI_BLOCK: i32 = 3;
pub const SKIP_MISSING_BLOCKS: i32 = 4;

/// Decide how an incoming normalized RTP frame/block relates to the active FEC queue.
#[no_mangle]
pub extern "C" fn pl_android_video_transition(
    current_frame: u32,
    incoming_frame: u32,
    current_block: u8,
    incoming_block: u8,
    pending_packets: u32,
    last_block: u8,
) -> i32 {
    let same_frame = incoming_frame == current_frame;
    if same_frame && incoming_block < current_block {
        return REJECT_OLD_BLOCK;
    }
    let changed = pending_packets == 0 || !same_frame || incoming_block != current_block;
    if !changed {
        return CONTINUE_BLOCK;
    }
    if pending_packets != 0 && same_frame && last_block != 0 {
        return SKIP_MISSED_MULTI_BLOCK;
    }
    let expected_block = if same_frame { current_block } else { 0 };
    if incoming_block != expected_block {
        return SKIP_MISSING_BLOCKS;
    }
    START_BLOCK
}

/// Preserve speculative RFI deduplication when the next observed frame has a gap.
#[no_mangle]
pub extern "C" fn pl_android_video_should_report_gap(
    current_frame: u32,
    incoming_frame: u32,
    already_reported: bool,
) -> bool {
    current_frame.wrapping_add(1) != incoming_frame || !already_reported
}

#[cfg(test)]
mod tests {
    use super::*;

    fn old_transition(current: u32, incoming: u32, current_block: u8, incoming_block: u8,
                      pending: u32, last_block: u8) -> i32 {
        let same_frame = current == incoming;
        if same_frame && incoming_block < current_block { return REJECT_OLD_BLOCK; }
        if pending == 0 || !same_frame || current_block != incoming_block {
            if pending != 0 && last_block != 0 && same_frame {
                return SKIP_MISSED_MULTI_BLOCK;
            }
            let expected = if same_frame { current_block } else { 0 };
            if incoming_block != expected { return SKIP_MISSING_BLOCKS; }
            START_BLOCK
        } else {
            CONTINUE_BLOCK
        }
    }

    #[test]
    fn matches_previous_c_block_transition_across_frame_and_block_boundaries() {
        let mut cases = 0usize;
        for current in [0u32, 1, 99, u32::MAX] {
            for delta in [0u32, 1, 2, u32::MAX] {
                let incoming = current.wrapping_add(delta);
                for current_block in [0u8, 1, 2, 255] {
                    for incoming_block in [0u8, 1, 2, 3, 255] {
                        for pending in [0u32, 1, 8] {
                            for last_block in [0u8, 1, 3] {
                                let want = old_transition(current, incoming, current_block,
                                    incoming_block, pending, last_block);
                                let got = pl_android_video_transition(current, incoming,
                                    current_block, incoming_block, pending, last_block);
                                assert_eq!(got, want);
                                cases += 1;
                            }
                        }
                    }
                }
            }
        }
        assert_eq!(cases, 4 * 4 * 4 * 5 * 3 * 3);
    }

    #[test]
    fn suppresses_duplicate_speculative_gap_notification_only_for_adjacent_frame() {
        assert!(!pl_android_video_should_report_gap(9, 10, true));
        assert!(pl_android_video_should_report_gap(9, 10, false));
        assert!(pl_android_video_should_report_gap(9, 11, true));
        assert!(!pl_android_video_should_report_gap(u32::MAX, 0, true));
    }
}
