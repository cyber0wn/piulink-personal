//! Accepted-packet FEC statistics transition used by Android's RTP video queue.
//! Queue admission, packet ownership, and the MediaCodec path remain native.

pub const FIRST_ACCEPTED_PACKET: u32 = 1;
pub const NEW_HIGHEST_SEQUENCE: u32 = 2;
pub const DATA_PACKET: u32 = 4;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlAndroidVideoPacketStats {
    pub received_highest_sequence_number: u32,
    pub missing_packets: u32,
    pub received_data_packets: u32,
    pub received_parity_packets: u32,
}

#[inline]
fn before16(left: u32, right: u32) -> bool {
    left.wrapping_sub(right) as u16 > u16::MAX / 2
}

pub fn transition(
    sequence: u32,
    lowest_sequence: u32,
    first_parity_sequence: u32,
    pending_packet_count: u32,
    before: PlAndroidVideoPacketStats,
) -> (u32, PlAndroidVideoPacketStats) {
    let mut next = before;
    let mut action = 0;

    if pending_packet_count == 1 {
        action |= FIRST_ACCEPTED_PACKET;
        next.missing_packets = next
            .missing_packets
            .wrapping_add(sequence.wrapping_sub(lowest_sequence) as u16 as u32);
        next.received_highest_sequence_number = sequence;
    } else if before16(before.received_highest_sequence_number, sequence) {
        action |= NEW_HIGHEST_SEQUENCE;
        next.missing_packets = next.missing_packets.wrapping_add(
            sequence
                .wrapping_sub(before.received_highest_sequence_number)
                .wrapping_sub(1) as u16 as u32,
        );
        next.received_highest_sequence_number = sequence;
    } else {
        next.missing_packets = next.missing_packets.wrapping_sub(1);
    }

    if before16(sequence, first_parity_sequence) {
        action |= DATA_PACKET;
        next.received_data_packets = next.received_data_packets.wrapping_add(1);
    } else {
        next.received_parity_packets = next.received_parity_packets.wrapping_add(1);
    }
    (action, next)
}

/// Update receive counters after native queue admission succeeds.
/// `before` is not mutated; `after` receives the new counters. The return bits let C retain
/// the original debug assertions against the pre-update and post-update state.
#[no_mangle]
pub unsafe extern "C" fn pl_android_video_packet_stats(
    sequence: u32,
    lowest_sequence: u32,
    first_parity_sequence: u32,
    pending_packet_count: u32,
    before: *const PlAndroidVideoPacketStats,
    after: *mut PlAndroidVideoPacketStats,
) -> u32 {
    if before.is_null() || after.is_null() {
        return 0;
    }
    // The C caller supplies two valid, non-aliasing stack structs for this synchronous call.
    let (action, next) = transition(
        sequence,
        lowest_sequence,
        first_parity_sequence,
        pending_packet_count,
        *before,
    );
    *after = next;
    action
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_gap_forward_hole_and_recovered_late_packet_have_expected_actions() {
        let base = PlAndroidVideoPacketStats::default();
        assert_eq!(
            transition(103, 100, 108, 1, base),
            (
                FIRST_ACCEPTED_PACKET | DATA_PACKET,
                PlAndroidVideoPacketStats {
                    received_highest_sequence_number: 103,
                    missing_packets: 3,
                    received_data_packets: 1,
                    received_parity_packets: 0
                }
            )
        );
        let before = PlAndroidVideoPacketStats {
            received_highest_sequence_number: 0xfffe,
            missing_packets: 1,
            received_data_packets: 2,
            received_parity_packets: 0,
        };
        assert_eq!(
            transition(1, 0xfffe, 4, 2, before),
            (
                NEW_HIGHEST_SEQUENCE | DATA_PACKET,
                PlAndroidVideoPacketStats {
                    received_highest_sequence_number: 1,
                    missing_packets: 3,
                    received_data_packets: 3,
                    received_parity_packets: 0
                }
            )
        );
        let before = PlAndroidVideoPacketStats {
            received_highest_sequence_number: 105,
            missing_packets: 2,
            received_data_packets: 4,
            received_parity_packets: 0,
        };
        assert_eq!(
            transition(103, 100, 108, 3, before),
            (
                DATA_PACKET,
                PlAndroidVideoPacketStats {
                    received_highest_sequence_number: 105,
                    missing_packets: 1,
                    received_data_packets: 5,
                    received_parity_packets: 0
                }
            )
        );
    }

    #[test]
    fn c_abi_state_is_four_u32_fields() {
        assert_eq!(std::mem::size_of::<PlAndroidVideoPacketStats>(), 16);
        assert_eq!(std::mem::align_of::<PlAndroidVideoPacketStats>(), 4);
    }

    #[test]
    fn packet_at_first_parity_sequence_increments_parity_counter() {
        let before = PlAndroidVideoPacketStats {
            received_highest_sequence_number: 107,
            missing_packets: 1,
            received_data_packets: 4,
            received_parity_packets: 0,
        };
        assert_eq!(
            transition(108, 100, 108, 2, before),
            (
                NEW_HIGHEST_SEQUENCE,
                PlAndroidVideoPacketStats {
                    received_highest_sequence_number: 108,
                    missing_packets: 1,
                    received_data_packets: 4,
                    received_parity_packets: 1,
                }
            )
        );
    }
}
