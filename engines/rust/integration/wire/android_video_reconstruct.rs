//! Android video queue policy for deciding whether an FEC frame can complete.
//! Allocation, packet ownership, callbacks, and the actual erasure repair stay in C.

pub const WAIT: i32 = 0;
pub const PREDICT_LOSS: i32 = 1;
pub const COMPLETE_WITHOUT_FEC: i32 = 2;
pub const FEC_UNSUPPORTED: i32 = 3;
pub const RUN_FEC: i32 = 4;

/// Select the next reconstruction action from the FEC block and stream state.
/// `validation` adds the extra parity shard needed by FEC validation mode.
#[no_mangle]
pub extern "C" fn pl_android_video_reconstruct_policy(
    data_packets: u32,
    parity_packets: u32,
    pending_packets: u32,
    missing_packets: u32,
    reported_loss: bool,
    reordered_data_seen: bool,
    fec_percentage: u32,
    received_data_packets: u32,
    server_generation: u32,
    validation: bool,
) -> i32 {
    let total = data_packets.saturating_add(parity_packets);
    let needed = data_packets.saturating_add(u32::from(validation && fec_percentage != 0));
    let readiness = crate::loss::pl_block_readiness(
        total,
        needed,
        pending_packets,
        missing_packets,
        reported_loss,
        reordered_data_seen,
    );
    if readiness != 1 {
        return if readiness == 2 { PREDICT_LOSS } else { WAIT };
    }

    let full_data_received = received_data_packets == data_packets;
    if full_data_received
        && (!validation || fec_percentage == 0 || server_generation < 5)
    {
        return COMPLETE_WITHOUT_FEC;
    }
    if server_generation < 5 {
        return FEC_UNSUPPORTED;
    }
    RUN_FEC
}

#[cfg(test)]
mod tests {
    use super::*;

    fn old_policy(
        data: u32,
        parity: u32,
        pending: u32,
        missing: u32,
        reported: bool,
        reordered: bool,
        pct: u32,
        received_data: u32,
        generation: u32,
        validation: bool,
    ) -> i32 {
        let total = data + parity;
        let needed = data + u32::from(validation && pct != 0);
        let readiness = crate::loss::pl_block_readiness(
            total, needed, pending, missing, reported, reordered,
        );
        if readiness != 1 {
            return if !reported && !reordered && readiness == 2 {
                PREDICT_LOSS
            } else {
                WAIT
            };
        }
        if validation {
            if (pct == 0 || generation < 5) && received_data == data {
                return COMPLETE_WITHOUT_FEC;
            }
        } else if received_data == data {
            return COMPLETE_WITHOUT_FEC;
        }
        if generation < 5 { FEC_UNSUPPORTED } else { RUN_FEC }
    }

    #[test]
    fn matches_previous_c_policy_across_fec_and_generation_boundaries() {
        let mut cases = 0;
        for data in [1u32, 2, 32, 1023] {
            for parity in [0u32, 1, 8] {
                for pending in [0, data.saturating_sub(1), data, data + 1] {
                    for missing in [0, parity, parity + 1] {
                        for reported in [false, true] {
                            for reordered in [false, true] {
                                for pct in [0, 20] {
                                    for received_data in [0, data.saturating_sub(1), data] {
                                        for generation in [3, 5] {
                                            for validation in [false, true] {
                                                let expected = old_policy(
                                                    data, parity, pending, missing, reported,
                                                    reordered, pct, received_data, generation,
                                                    validation,
                                                );
                                                let actual = pl_android_video_reconstruct_policy(
                                                    data, parity, pending, missing, reported,
                                                    reordered, pct, received_data, generation,
                                                    validation,
                                                );
                                                assert_eq!(actual, expected);
                                                cases += 1;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        assert_eq!(cases, 13_824);
    }

    #[test]
    fn waits_for_validation_parity_then_runs_repair() {
        assert_eq!(
            pl_android_video_reconstruct_policy(4, 1, 4, 0, false, false, 10, 4, 5, true),
            WAIT
        );
        assert_eq!(
            pl_android_video_reconstruct_policy(4, 1, 5, 0, false, false, 10, 4, 5, true),
            RUN_FEC
        );
    }
}
