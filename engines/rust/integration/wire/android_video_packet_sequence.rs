//! Android video depacketizer sequence decisions for normalized RTP packets.

pub const DROP_OLD_FRAME: u32 = 1;
pub const CORRUPT_STREAM_SEQUENCE: u32 = 2;
pub const FRAME_GAP: u32 = 4;

#[inline]
fn is_before32(left: u32, right: u32) -> bool {
    left.wrapping_sub(right) > u32::MAX / 2
}

#[inline]
fn is_before24(left: u32, right: u32) -> bool {
    left.wrapping_sub(right) & 0x00ff_ffff > 0x00ff_ffff / 2
}

/// Classify a packet after its frame and 24-bit stream sequence fields are normalized.
/// State mutation, logging, callbacks, and allocation ownership remain native.
#[no_mangle]
pub extern "C" fn pl_android_video_packet_sequence(
    frame_index: u32,
    next_frame_number: u32,
    stream_packet_index: u32,
    last_packet_in_stream: u32,
    is_start_of_frame: bool,
    first_packet: bool,
) -> u32 {
    if is_before32(frame_index, next_frame_number) {
        return DROP_OLD_FRAME;
    }

    let expected_packet = last_packet_in_stream.wrapping_add(1) & 0x00ff_ffff;
    if is_before24(stream_packet_index, expected_packet)
        || (!is_start_of_frame && stream_packet_index != expected_packet)
    {
        return CORRUPT_STREAM_SEQUENCE;
    }

    if first_packet && is_before32(next_frame_number, frame_index) {
        FRAME_GAP
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pinned_c(frame: u32, next: u32, stream: u32, last: u32, sof: bool, first: bool) -> u32 {
        let is_before32 = |x: u32, y: u32| x.wrapping_sub(y) > u32::MAX / 2;
        let u24 = |x: u32| x & 0x00ff_ffff;
        let is_before24 = |x: u32, y: u32| u24(x.wrapping_sub(y)) > 0x00ff_ffff / 2;
        if is_before32(frame, next) {
            return DROP_OLD_FRAME;
        }
        if is_before24(stream, u24(last.wrapping_add(1)))
            || (!sof && stream != u24(last.wrapping_add(1)))
        {
            return CORRUPT_STREAM_SEQUENCE;
        }
        if first && is_before32(next, frame) {
            FRAME_GAP
        } else {
            0
        }
    }

    #[test]
    fn matches_pinned_c_packet_order_and_frame_gap_rules() {
        let frames = [0, 1, 3, u32::MAX - 1, u32::MAX];
        let streams = [0, 1, 0x007f_ffff, 0x00ff_fffe, 0x00ff_ffff, u32::MAX];
        let mut cases = 0;
        for frame in frames {
            for next in frames {
                for stream in streams {
                    for last in streams {
                        for sof in [false, true] {
                            for first in [false, true] {
                                let expected = pinned_c(frame, next, stream, last, sof, first);
                                let actual = pl_android_video_packet_sequence(
                                    frame, next, stream, last, sof, first,
                                );
                                assert_eq!(actual, expected);
                                cases += 1;
                            }
                        }
                    }
                }
            }
        }
        assert_eq!(cases, 5 * 5 * 6 * 6 * 2 * 2);
    }

    #[test]
    fn old_frame_precedes_stream_error_and_start_packet_can_resync() {
        assert_eq!(pl_android_video_packet_sequence(9, 10, 8, 20, true, true), DROP_OLD_FRAME);
        assert_eq!(pl_android_video_packet_sequence(10, 10, 8, 20, true, true), CORRUPT_STREAM_SEQUENCE);
        assert_eq!(pl_android_video_packet_sequence(12, 10, 0, 0x00ff_ffff, true, true), FRAME_GAP);
        assert_eq!(pl_android_video_packet_sequence(12, 10, 2, 0, false, true), CORRUPT_STREAM_SEQUENCE);
    }
}
