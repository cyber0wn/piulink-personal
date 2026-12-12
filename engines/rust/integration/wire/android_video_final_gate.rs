//! Android video depacketizer final-frame acceptance and recovery gate.

pub const WAIT_FOR_IDR: u32 = 1;
pub const REQUEST_IDR: u32 = 2;
pub const WAIT_FOR_RFI: u32 = 4;
pub const DISCARD_FRAME: u32 = 8;
pub const DROP_FRAME_STATE: u32 = 16;
pub const PRESERVE_IDR_STATE: u32 = 32;

/// Select final-frame handling; native C performs logs, callbacks, state changes and cleanup.
#[no_mangle]
pub extern "C" fn pl_android_video_final_gate(
    waiting_for_idr: bool,
    waiting_for_rfi: bool,
    waiting_for_next_success: bool,
    drop_state_pending: bool,
    nal_chain_present: bool,
    idr_frame: bool,
) -> u32 {
    if waiting_for_idr {
        return WAIT_FOR_IDR
            | DISCARD_FRAME
            | if waiting_for_next_success { REQUEST_IDR } else { 0 };
    }
    if waiting_for_rfi {
        return WAIT_FOR_RFI | DISCARD_FRAME;
    }
    if drop_state_pending {
        if nal_chain_present && idr_frame {
            return PRESERVE_IDR_STATE;
        }
        return DROP_FRAME_STATE;
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pinned_c(
        waiting_idr: bool,
        waiting_rfi: bool,
        waiting_next: bool,
        drop_pending: bool,
        nal_chain: bool,
        idr: bool,
    ) -> u32 {
        if waiting_idr || waiting_rfi {
            if waiting_idr {
                return WAIT_FOR_IDR
                    | DISCARD_FRAME
                    | if waiting_next { REQUEST_IDR } else { 0 };
            }
            return WAIT_FOR_RFI | DISCARD_FRAME;
        }
        if drop_pending {
            if nal_chain && idr {
                return PRESERVE_IDR_STATE;
            }
            return DROP_FRAME_STATE;
        }
        0
    }

    #[test]
    fn matches_pinned_c_gate_for_all_wait_drop_and_frame_states() {
        let mut cases = 0;
        for waiting_idr in [false, true] {
            for waiting_rfi in [false, true] {
                for waiting_next in [false, true] {
                    for drop_pending in [false, true] {
                        for nal_chain in [false, true] {
                            for idr in [false, true] {
                                let expected = pinned_c(
                                    waiting_idr,
                                    waiting_rfi,
                                    waiting_next,
                                    drop_pending,
                                    nal_chain,
                                    idr,
                                );
                                let actual = pl_android_video_final_gate(
                                    waiting_idr,
                                    waiting_rfi,
                                    waiting_next,
                                    drop_pending,
                                    nal_chain,
                                    idr,
                                );
                                assert_eq!(actual, expected);
                                cases += 1;
                            }
                        }
                    }
                }
            }
        }
        assert_eq!(cases, 2usize.pow(6));
    }

    #[test]
    fn idr_wait_has_priority_and_requests_only_after_a_success_candidate() {
        assert_eq!(
            pl_android_video_final_gate(true, true, false, false, true, true),
            WAIT_FOR_IDR | DISCARD_FRAME,
        );
        assert_eq!(
            pl_android_video_final_gate(true, false, true, false, false, false),
            WAIT_FOR_IDR | REQUEST_IDR | DISCARD_FRAME,
        );
        assert_eq!(
            pl_android_video_final_gate(false, true, false, false, false, false),
            WAIT_FOR_RFI | DISCARD_FRAME,
        );
        assert_eq!(
            pl_android_video_final_gate(false, false, false, true, true, true),
            PRESERVE_IDR_STATE,
        );
        assert_eq!(
            pl_android_video_final_gate(false, false, false, true, false, true),
            DROP_FRAME_STATE,
        );
    }
}
