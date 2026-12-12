//! Android video frame-header effects on IDR and reference-invalidation wait state.

pub const CLEAR_IDR_WAIT: u32 = 1;
pub const CLEAR_RFI_WAIT: u32 = 2;
pub const CLEAR_NEXT_SUCCESS_WAIT: u32 = 4;
pub const SET_FRAME_IDR: u32 = 8;
pub const RFI_SATISFIED: u32 = 16;
pub const RECOGNIZED_KIND: u32 = 32;

/// Select state transitions after a normalized modern GFE frame header is parsed.
/// Header parsing, logs, invalid-kind assertions, and decoder ownership remain native.
#[no_mangle]
pub extern "C" fn pl_android_video_header_state(
    kind: u32,
    bitstream_codec: bool,
    waiting_rfi: bool,
) -> u32 {
    let mut action = RECOGNIZED_KIND;
    match kind {
        1 | 104 => return action,
        2 => {
            if !bitstream_codec {
                action |= CLEAR_IDR_WAIT | CLEAR_NEXT_SUCCESS_WAIT | SET_FRAME_IDR;
            }
        }
        4 | 5 => {}
        _ => return 0,
    }
    if matches!(kind, 2 | 4 | 5) && waiting_rfi {
        action |= CLEAR_RFI_WAIT | CLEAR_NEXT_SUCCESS_WAIT | RFI_SATISFIED;
    }
    action
}

#[cfg(test)]
mod tests {
    use super::*;

    fn old_c(kind: u32, bitstream: bool, waiting_rfi: bool) -> u32 {
        let mut action = RECOGNIZED_KIND;
        match kind {
            1 => return action,
            2 => {
                if !bitstream {
                    action |= CLEAR_IDR_WAIT | CLEAR_NEXT_SUCCESS_WAIT | SET_FRAME_IDR;
                }
            }
            4 | 5 => {}
            104 => return action,
            _ => return 0,
        }
        if matches!(kind, 2 | 4 | 5) && waiting_rfi {
            action |= CLEAR_RFI_WAIT | CLEAR_NEXT_SUCCESS_WAIT | RFI_SATISFIED;
        }
        action
    }

    #[test]
    fn matches_pinned_c_header_effects_for_kind_codec_and_rfi_wait_state() {
        let mut cases = 0;
        for kind in [0, 1, 2, 3, 4, 5, 104, 255] {
            for bitstream in [false, true] {
                for waiting_rfi in [false, true] {
                    assert_eq!(
                        pl_android_video_header_state(kind, bitstream, waiting_rfi),
                        old_c(kind, bitstream, waiting_rfi),
                    );
                    cases += 1;
                }
            }
        }
        assert_eq!(cases, 8 * 2 * 2);
    }

    #[test]
    fn idr_can_satisfy_both_waits_but_bitstream_codec_keeps_idr_wait() {
        let modern_avc_idr = pl_android_video_header_state(2, true, true);
        assert_eq!(modern_avc_idr, RECOGNIZED_KIND | CLEAR_RFI_WAIT | CLEAR_NEXT_SUCCESS_WAIT | RFI_SATISFIED);
        let other_codec_idr = pl_android_video_header_state(2, false, true);
        assert_eq!(other_codec_idr, CLEAR_IDR_WAIT | CLEAR_RFI_WAIT
            | CLEAR_NEXT_SUCCESS_WAIT | SET_FRAME_IDR | RFI_SATISFIED | RECOGNIZED_KIND);
    }
}
