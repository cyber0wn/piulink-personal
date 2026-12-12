use std::ffi::c_void;

const LOSS_REPORT_MS: u32 = 50;
const PERIODIC_PING_MS: u32 = 100;

fn legacy_report(good: u32) -> [u8; 32] {
    let mut bytes = [0; 32];
    bytes[4..8].copy_from_slice(&LOSS_REPORT_MS.to_le_bytes());
    bytes[8..12].copy_from_slice(&1000u32.to_le_bytes());
    bytes[12..20].copy_from_slice(&u64::from(good).to_le_bytes());
    bytes[28..].copy_from_slice(&20u32.to_le_bytes());
    bytes
}

#[repr(C)]
pub struct FeedbackOps {
    pub stopped: extern "C" fn() -> bool,
    pub fec: extern "C" fn() -> i32,
    pub send: extern "C" fn(u16, *const u8, u16, bool) -> bool,
    pub sleep: extern "C" fn(u32),
}

/// Native FEC callbacks dequeue and free one message at a time. They return
/// 1 after sending, 0 if the queue is empty, and a negative value on failure.
#[no_mangle]
pub extern "C" fn pl_client_loss_feedback(
    periodic: bool,
    sunshine: bool,
    loss_type: u16,
    ops: &FeedbackOps,
    last_good_frame: extern "C" fn() -> u32,
) -> bool {
    let ping = [4, 0, 0, 0, 0, 0, 0, 0];
    while !(ops.stopped)() {
        if periodic && sunshine {
            loop {
                match (ops.fec)() {
                    0 => break,
                    1 => (),
                    _ => return false,
                }
            }
        }
        let sent = if periodic {
            (ops.send)(0x0200, ping.as_ptr(), 8, true)
        } else {
            let report = legacy_report(last_good_frame());
            (ops.send)(loss_type, report.as_ptr(), 32, false)
        };
        if !sent {
            return false;
        }
        (ops.sleep)(if periodic { PERIODIC_PING_MS } else { LOSS_REPORT_MS });
    }
    true
}

type SendUrgent = extern "C" fn(u16, *const c_void, u16) -> bool;

#[no_mangle]
pub extern "C" fn pl_client_request_idr(
    explicit: bool,
    latest: u32,
    idr_type: u16,
    invalidation_type: u16,
    payload: *const c_void,
    payload_len: u16,
    send: SendUrgent,
) -> bool {
    if explicit {
        return send(idr_type, payload, payload_len);
    }
    pl_client_request_invalidation(latest.saturating_sub(32), latest, invalidation_type, send)
}

fn ref_range(first: u32, last: u32) -> [u8; 24] {
    let mut bytes = [0; 24];
    bytes[..8].copy_from_slice(&u64::from(first).to_le_bytes());
    bytes[8..16].copy_from_slice(&u64::from(last).to_le_bytes());
    bytes
}

#[no_mangle]
pub extern "C" fn pl_client_request_invalidation(
    first: u32,
    last: u32,
    invalidation_type: u16,
    send: SendUrgent,
) -> bool {
    let bytes = ref_range(first, last);
    send(invalidation_type, bytes.as_ptr().cast(), 24)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_reports_are_little_endian_and_reserved_bytes_zero() {
        let report = legacy_report(0xfedcba98);
        assert_eq!(&report[12..20], &[0x98, 0xba, 0xdc, 0xfe, 0, 0, 0, 0]);
        assert_eq!(&report[20..28], &[0; 8]);
        let range = ref_range(21, 53);
        assert_eq!((range[0], range[8]), (21, 53));
        assert_eq!(&range[16..], &[0; 8]);
    }
}
