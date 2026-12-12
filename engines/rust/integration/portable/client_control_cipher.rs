use crate::media_crypto::control_packet;
use std::slice;

const HEADER: usize = 28;
const V1_OFFSET: usize = HEADER - 2;
const MAX_PACKET: usize = u16::MAX as usize + 4;

#[no_mangle]
pub unsafe extern "C" fn pl_client_control_seal(
    key: &[u8; 16],
    modern: bool,
    sequence: &mut u64,
    kind: u16,
    data: *mut u8,
    len: usize,
) -> bool {
    if data.is_null() || !(HEADER..=MAX_PACKET).contains(&len) {
        return false;
    }
    let Ok(seq) = u32::try_from(*sequence) else {
        return false;
    };
    let wire = slice::from_raw_parts_mut(data, len);
    wire[24..26].copy_from_slice(&kind.to_le_bytes());
    wire[26..HEADER].copy_from_slice(&((len - HEADER) as u16).to_le_bytes());
    *sequence += 1;
    control_packet(key, modern, false, true, seq, wire)
}

#[no_mangle]
pub unsafe extern "C" fn pl_client_control_open(
    key: &[u8; 16],
    modern: bool,
    data: *mut u8,
    len: usize,
) -> usize {
    if data.is_null() || !(HEADER..=MAX_PACKET).contains(&len) {
        return 0;
    }
    let wire = slice::from_raw_parts_mut(data, len);
    if !control_packet(key, modern, true, false, 0, wire) {
        return 0;
    }
    // The original V1 dispatcher reads the type followed by payload bytes.
    wire.copy_within(24..26, V1_OFFSET);
    len - V1_OFFSET
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outgoing_sequence_does_not_wrap_and_new_sessions_start_at_zero() {
        let key = [0x65; 16];
        let mut wire = [0; HEADER];
        let mut sequence = u32::MAX as u64;
        let mut send = |number: &mut u64| unsafe {
            pl_client_control_seal(&key, true, number, 5, wire.as_mut_ptr(), wire.len())
        };
        assert!(send(&mut sequence));
        assert!(!send(&mut sequence));
        assert_eq!(sequence, u32::MAX as u64 + 1);
        assert!(send(&mut 0));
        assert_eq!(&wire[4..8], &[0; 4]);
    }

    #[test]
    fn incoming_record_rejects_trailing_bytes_before_returning_v1_payload() {
        let key = [0x41; 16];
        let mut wire = vec![0; HEADER + 1];
        wire[24..].copy_from_slice(&[0x15, 0x55, 1, 0, 0x22]);
        assert!(control_packet(&key, true, true, true, 15, &mut wire));
        wire.push(0);
        let open = |wire: &mut Vec<u8>| unsafe {
            pl_client_control_open(&key, true, wire.as_mut_ptr(), wire.len())
        };
        assert_eq!(open(&mut wire), 0);
        wire.pop();
        assert_eq!(open(&mut wire), 3);
        assert_eq!(&wire[V1_OFFSET..], &[0x15, 0x55, 0x22]);
    }
}
