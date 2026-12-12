use super::{audio_sender::pl_audio_iv, media_crypto::pl_opus_crypt};
use std::{ffi::c_void, ptr, slice};

const RTP_HEADER: usize = 12;
const MAX_PACKET_SIZE: usize = 1400;
const MAX_PADDED: usize = (MAX_PACKET_SIZE / 16 + 1) * 16;
const OK: i32 = 0;
const BAD_PACKET: i32 = -1;
const DECRYPT_FAILED: i32 = -2;

#[repr(C)]
pub struct Ops {
    sample: extern "C" fn(*mut c_void, *const u8, usize, bool, bool),
    gap: extern "C" fn(*mut c_void, u16, u16),
    decrypt_failed: extern "C" fn(*mut c_void, u16),
}

/// Interpret the normalized native-endian RTP audio packet and synchronously
/// deliver clear Opus or a PLC placeholder through the native callback shim.
#[no_mangle]
pub unsafe extern "C" fn pl_audio_decode_input(
    last_sequence: &mut u16,
    packet: *const u8,
    length: usize,
    encrypted: bool,
    key: *const u8,
    key_length: usize,
    key_id: u32,
    context: *mut c_void,
    ops: &Ops,
) -> i32 {
    if length == 0 {
        (ops.sample)(context, ptr::null(), 0, true, encrypted);
        return OK;
    }
    if packet.is_null() || !(RTP_HEADER + 1..=MAX_PACKET_SIZE).contains(&length) {
        return BAD_PACKET;
    }
    let bytes = slice::from_raw_parts(packet, length);
    let sequence = u16::from_ne_bytes([bytes[2], bytes[3]]);
    if *last_sequence != 0 && last_sequence.wrapping_add(1) != sequence {
        (ops.gap)(context, last_sequence.wrapping_add(1), sequence);
    }
    *last_sequence = sequence;
    let payload = &bytes[RTP_HEADER..];
    if encrypted {
        if key.is_null() || key_length != 16 {
            (ops.decrypt_failed)(context, sequence);
            return DECRYPT_FAILED;
        }
        let mut iv = [0u8; 16];
        pl_audio_iv(&mut iv, key_id, sequence);
        let mut decoded = [0u8; MAX_PADDED];
        let decoded_length = pl_opus_crypt(
            key,
            key_length,
            iv.as_ptr(),
            false,
            payload.as_ptr(),
            payload.len(),
            decoded.as_mut_ptr(),
            decoded.len(),
        );
        if decoded_length <= 0 {
            (ops.decrypt_failed)(context, sequence);
            return DECRYPT_FAILED;
        }
        (ops.sample)(
            context,
            decoded.as_ptr(),
            decoded_length as usize,
            false,
            true,
        );
    } else {
        (ops.sample)(context, payload.as_ptr(), payload.len(), false, false);
    }
    OK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Capture {
        samples: Vec<Vec<u8>>,
        plc: usize,
        encrypted: Vec<bool>,
        gaps: Vec<(u16, u16)>,
        failures: Vec<u16>,
    }
    extern "C" fn sample(
        ctx: *mut c_void,
        data: *const u8,
        len: usize,
        plc: bool,
        encrypted: bool,
    ) {
        let c = unsafe { &mut *ctx.cast::<Capture>() };
        if plc {
            c.plc += 1;
            c.samples.push(Vec::new());
        } else {
            c.samples
                .push(unsafe { slice::from_raw_parts(data, len) }.to_vec());
        }
        c.encrypted.push(encrypted);
    }
    extern "C" fn gap(ctx: *mut c_void, expected: u16, got: u16) {
        unsafe { &mut *ctx.cast::<Capture>() }
            .gaps
            .push((expected, got));
    }
    extern "C" fn decrypt_failed(ctx: *mut c_void, sequence: u16) {
        unsafe { &mut *ctx.cast::<Capture>() }
            .failures
            .push(sequence);
    }
    const OPS: Ops = Ops {
        sample,
        gap,
        decrypt_failed,
    };

    fn packet(sequence: u16, payload: &[u8]) -> Vec<u8> {
        let mut packet = vec![0u8; RTP_HEADER];
        packet[2..4].copy_from_slice(&sequence.to_ne_bytes());
        packet.extend_from_slice(payload);
        packet
    }
    fn decode(
        last: &mut u16,
        packet: &[u8],
        encrypted: bool,
        key: &[u8; 16],
        key_id: u32,
        capture: &mut Capture,
    ) -> i32 {
        unsafe {
            pl_audio_decode_input(
                last,
                packet.as_ptr(),
                packet.len(),
                encrypted,
                key.as_ptr(),
                key.len(),
                key_id,
                (capture as *mut Capture).cast(),
                &OPS,
            )
        }
    }

    #[test]
    fn clear_packets_report_gaps_wrap_and_keep_legacy_zero_sentinel() {
        let key = [0x31; 16];
        let mut last = 0;
        let mut c = Capture::default();
        let first = packet(0, b"zero");
        assert_eq!(decode(&mut last, &first, false, &key, 0, &mut c), OK);
        let second = packet(1, b"one");
        assert_eq!(decode(&mut last, &second, false, &key, 0, &mut c), OK);
        let wrap = packet(u16::MAX, b"late");
        assert_eq!(decode(&mut last, &wrap, false, &key, 0, &mut c), OK);
        let next = packet(0, b"wrap");
        assert_eq!(decode(&mut last, &next, false, &key, 0, &mut c), OK);
        let gap_packet = packet(4, b"gap");
        assert_eq!(decode(&mut last, &gap_packet, false, &key, 0, &mut c), OK);
        let second_gap = packet(6, b"gap2");
        assert_eq!(decode(&mut last, &second_gap, false, &key, 0, &mut c), OK);
        assert_eq!(
            c.samples,
            vec![
                b"zero".to_vec(),
                b"one".to_vec(),
                b"late".to_vec(),
                b"wrap".to_vec(),
                b"gap".to_vec(),
                b"gap2".to_vec()
            ]
        );
        assert_eq!(c.gaps, [(2, u16::MAX), (5, 6)]);
        assert_eq!(last, 6);
    }

    #[test]
    fn placeholder_uses_plc_without_changing_sequence_state() {
        let key = [0x44; 16];
        let mut last = 123;
        let mut c = Capture::default();
        assert_eq!(
            unsafe {
                pl_audio_decode_input(
                    &mut last,
                    ptr::null(),
                    0,
                    false,
                    key.as_ptr(),
                    16,
                    0,
                    (&mut c as *mut Capture).cast(),
                    &OPS,
                )
            },
            OK
        );
        assert_eq!(last, 123);
        assert_eq!(c.plc, 1);
    }

    #[test]
    fn encrypted_payload_uses_audio_iv_and_rejects_bad_padding() {
        let key = [0x65; 16];
        let key_id = 0x1122_3344;
        let sequence = 42;
        let mut iv = [0; 16];
        pl_audio_iv(&mut iv, key_id, sequence);
        let clear = b"valid opus packet payload";
        let mut encrypted = [0; 64];
        let encrypted_len = unsafe {
            pl_opus_crypt(
                key.as_ptr(),
                key.len(),
                iv.as_ptr(),
                true,
                clear.as_ptr(),
                clear.len(),
                encrypted.as_mut_ptr(),
                encrypted.len(),
            )
        };
        assert!(encrypted_len > 0);
        let encrypted_packet = packet(sequence, &encrypted[..encrypted_len as usize]);
        let mut last = 0;
        let mut c = Capture::default();
        assert_eq!(
            decode(&mut last, &encrypted_packet, true, &key, key_id, &mut c),
            OK
        );
        assert_eq!(c.samples, vec![clear.to_vec()]);
        assert_eq!(c.encrypted, [true]);

        let invalid = packet(43, &[0x77; 16]);
        assert_eq!(
            decode(&mut last, &invalid, true, &key, key_id, &mut c),
            DECRYPT_FAILED
        );
        assert_eq!(c.failures, [43]);
        assert_eq!(last, 43);
    }

    #[test]
    fn malformed_nonempty_packet_never_updates_sequence_or_calls_sink() {
        let key = [0x11; 16];
        let mut last = 9;
        let mut c = Capture::default();
        for length in [8, RTP_HEADER, MAX_PACKET_SIZE + 1] {
            assert_eq!(
                decode(&mut last, &vec![0; length], false, &key, 0, &mut c),
                BAD_PACKET
            );
        }
        assert_eq!(last, 9);
        assert!(c.samples.is_empty());
    }
}
