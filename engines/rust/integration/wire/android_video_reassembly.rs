//! Android decode-unit queue result classification.

pub const QUEUE_ACCEPTED: u32 = 0;
pub const QUEUE_OVERFLOW: u32 = 1;
pub const QUEUE_INTERRUPTED: u32 = 2;
pub const QUEUE_REJECTED: u32 = 3;

pub const LBQ_SUCCESS: i32 = 0;
pub const LBQ_INTERRUPTED: i32 = 1;
pub const LBQ_BOUND_EXCEEDED: i32 = 2;

/// Classify the raw native queue result. Only exact success transfers ownership to the queue.
#[no_mangle]
pub extern "C" fn pl_android_video_reassembly_disposition(queue_result: i32) -> u32 {
    match queue_result {
        LBQ_SUCCESS => QUEUE_ACCEPTED,
        LBQ_BOUND_EXCEEDED => QUEUE_OVERFLOW,
        LBQ_INTERRUPTED => QUEUE_INTERRUPTED,
        _ => QUEUE_REJECTED,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_exact_native_queue_codes_and_rejects_every_unknown() {
        assert_eq!(pl_android_video_reassembly_disposition(LBQ_SUCCESS), QUEUE_ACCEPTED);
        assert_eq!(pl_android_video_reassembly_disposition(LBQ_BOUND_EXCEEDED), QUEUE_OVERFLOW);
        assert_eq!(pl_android_video_reassembly_disposition(LBQ_INTERRUPTED), QUEUE_INTERRUPTED);
        for status in [i32::MIN, -1, 3, 4, i32::MAX] {
            assert_eq!(pl_android_video_reassembly_disposition(status), QUEUE_REJECTED);
        }
    }

    #[test]
    fn only_success_transfers_queue_ownership() {
        for status in [LBQ_INTERRUPTED, LBQ_BOUND_EXCEEDED, -1, 3, 4] {
            assert_ne!(pl_android_video_reassembly_disposition(status), QUEUE_ACCEPTED);
        }
    }
}
