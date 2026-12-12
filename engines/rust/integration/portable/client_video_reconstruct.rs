//! Windows Qt client's decision policy for an incoming video FEC block.
//! Packet ownership and allocations remain in C; Reed-Solomon repair already
//! runs in the shared Rust wire core.

pub const WAIT: i32 = 0;
pub const PREDICT_LOSS: i32 = 1;
pub const COMPLETE_WITHOUT_FEC: i32 = 2;
pub const FEC_UNSUPPORTED: i32 = 3;
pub const RUN_FEC: i32 = 4;

#[repr(C)]
pub struct VideoReconstructPlan {
    pub needed_packets: u32,
    pub action: i32,
}

fn decide(
    data_packets: u32,
    parity_packets: u32,
    pending_packets: u32,
    missing_packets: u32,
    reported_loss: bool,
    reordered_data_seen: bool,
    fec_percentage: u32,
    received_data_packets: u32,
    server_generation: i32,
    validation: bool,
) -> VideoReconstructPlan {
    let total_packets = data_packets.saturating_add(parity_packets);
    let needed_packets = data_packets
        .saturating_add(u32::from(validation && fec_percentage != 0));

    let readiness = crate::loss::pl_block_readiness(
        total_packets,
        needed_packets,
        pending_packets,
        missing_packets,
        reported_loss,
        reordered_data_seen,
    );
    let action = if readiness != 1 {
        if readiness == 2 { PREDICT_LOSS } else { WAIT }
    } else if received_data_packets == data_packets
        && (!validation || fec_percentage == 0 || server_generation < 5)
    {
        COMPLETE_WITHOUT_FEC
    } else if server_generation < 5 {
        FEC_UNSUPPORTED
    } else {
        RUN_FEC
    };

    VideoReconstructPlan { needed_packets, action }
}

/// Decide whether the C adapter waits, reports an unrecoverable block,
/// delivers already complete data, rejects unsupported old-server FEC, or
/// invokes the native allocator and Rust Reed-Solomon repair path.
#[no_mangle]
pub extern "C" fn pl_client_video_reconstruct_plan(
    data_packets: u32,
    parity_packets: u32,
    pending_packets: u32,
    missing_packets: u32,
    reported_loss: bool,
    reordered_data_seen: bool,
    fec_percentage: u32,
    received_data_packets: u32,
    server_generation: i32,
    validation: bool,
) -> VideoReconstructPlan {
    decide(
        data_packets,
        parity_packets,
        pending_packets,
        missing_packets,
        reported_loss,
        reordered_data_seen,
        fec_percentage,
        received_data_packets,
        server_generation,
        validation,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    // Direct transcription of pinned Moonlight-common-c 8599b60's
    // reconstructFrame decision branches, independent from the candidate.
    fn old_c_policy(
        data: u32,
        parity: u32,
        pending: u32,
        missing: u32,
        reported: bool,
        reordered: bool,
        fec_percentage: u32,
        received_data: u32,
        generation: i32,
        validation: bool,
    ) -> VideoReconstructPlan {
        let total = data + parity;
        let needed = data + u32::from(validation && fec_percentage != 0);

        let readiness = if needed > total {
            0
        } else if pending >= needed {
            1
        } else if !reported && !reordered && missing > total - needed {
            2
        } else {
            0
        };
        let action = if readiness != 1 {
            if readiness == 2 { PREDICT_LOSS } else { WAIT }
        } else {
            if validation {
                if (fec_percentage == 0 || generation < 5) && received_data == data {
                    return VideoReconstructPlan {
                        needed_packets: needed,
                        action: COMPLETE_WITHOUT_FEC,
                    };
                }
            } else if received_data == data {
                return VideoReconstructPlan {
                    needed_packets: needed,
                    action: COMPLETE_WITHOUT_FEC,
                };
            }

            if generation < 5 {
                FEC_UNSUPPORTED
            } else {
                RUN_FEC
            }
        };

        VideoReconstructPlan { needed_packets: needed, action }
    }

    #[test]
    fn matches_pinned_c_policy_across_fec_and_generation_boundaries() {
        let mut cases = 0;
        for data in [1u32, 2, 32, 1023] {
            for (parity, percentage) in [(0u32, 0u32), (1, 0), (1, 20), (8, 0), (8, 20)] {
                for pending in [0, data.saturating_sub(1), data, data + 1] {
                    for missing in [0, parity, parity + 1] {
                        for reported in [false, true] {
                            for reordered in [false, true] {
                                for received_data in [0, data.saturating_sub(1), data] {
                                    for generation in [-1, 3, 5] {
                                        for validation in [false, true] {
                                            let args = (
                                                data, parity, pending, missing, reported,
                                                reordered, percentage, received_data,
                                                generation, validation,
                                            );
                                            let expected = old_c_policy(
                                                args.0, args.1, args.2, args.3, args.4,
                                                args.5, args.6, args.7, args.8, args.9,
                                            );
                                            let actual = decide(
                                                args.0, args.1, args.2, args.3, args.4,
                                                args.5, args.6, args.7, args.8, args.9,
                                            );
                                            assert_eq!(actual.needed_packets, expected.needed_packets, "{args:?}");
                                            assert_eq!(actual.action, expected.action, "{args:?}");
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
        assert_eq!(cases, 17_280);
    }

    #[test]
    fn validation_requirement_beyond_total_is_a_safe_wait() {
        let plan = decide(4, 0, 4, 0, false, false, 20, 4, 5, true);
        assert_eq!(plan.needed_packets, 5);
        assert_eq!(plan.action, WAIT);
    }
}
