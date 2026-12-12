use std::slice;

const RUMBLE: i32 = 6;
const HDR: i32 = 8;
const TRIGGER: i32 = 9;
const MOTION: i32 = 10;
const LED: i32 = 11;
const HDR_FIELD_COUNT: usize = 13;

#[repr(C)]
#[derive(Default)]
pub struct Feedback {
    pub kind: i32,
    pub controller: u16,
    pub first: u16,
    pub second: u16,
    pub motion_type: u8,
    pub rgb: [u8; 3],
}

#[no_mangle]
pub unsafe extern "C" fn pl_feedback_kind(packet_type: u16, types: *const u16) -> i32 {
    if types.is_null() {
        return -1;
    }
    super::client_control_route::feedback_kind(packet_type, &*types.cast::<[u16; 5]>())
}

#[no_mangle]
pub unsafe extern "C" fn pl_android_control_route(
    packet_type: u16,
    types: *const u16,
    termination_type: u16,
    ack_type: u16,
    out: *mut super::client_control_route::ControlRoute,
) -> bool {
    super::client_control_route::pl_client_control_route(
        packet_type,
        types,
        termination_type,
        ack_type,
        out,
    )
}

#[no_mangle]
pub extern "C" fn pl_feedback_can_collapse(
    current_kind: i32,
    current_controller: u16,
    next_kind: i32,
    next_controller: u16,
) -> bool {
    if current_kind != next_kind {
        return false;
    }
    match current_kind {
        RUMBLE | TRIGGER | LED => current_controller == next_controller,
        HDR => true,
        _ => false,
    }
}

/// Parse the little-endian body after the one-word ENet control header.
/// Rumble packets have four protocol bytes before their three values.
#[no_mangle]
pub unsafe extern "C" fn pl_feedback_parse(
    kind: i32,
    bytes: *const u8,
    length: usize,
    out: *mut Feedback,
) -> bool {
    if out.is_null() || (bytes.is_null() && length != 0) {
        return false;
    }
    let body = if length == 0 {
        &[]
    } else {
        slice::from_raw_parts(bytes, length)
    };
    let mut value = Feedback {
        kind,
        ..Feedback::default()
    };
    match kind {
        RUMBLE => {
            let p = body.get(4..10);
            let Some(p) = p else { return false };
            value.controller = u16::from_le_bytes([p[0], p[1]]);
            value.first = u16::from_le_bytes([p[2], p[3]]);
            value.second = u16::from_le_bytes([p[4], p[5]]);
        }
        TRIGGER => {
            let Some(p) = body.get(..6) else { return false };
            value.controller = u16::from_le_bytes([p[0], p[1]]);
            value.first = u16::from_le_bytes([p[2], p[3]]);
            value.second = u16::from_le_bytes([p[4], p[5]]);
        }
        MOTION => {
            let Some(p) = body.get(..5) else { return false };
            value.controller = u16::from_le_bytes([p[0], p[1]]);
            value.first = u16::from_le_bytes([p[2], p[3]]);
            value.motion_type = p[4];
        }
        LED => {
            let Some(p) = body.get(..5) else { return false };
            value.controller = u16::from_le_bytes([p[0], p[1]]);
            value.rgb.copy_from_slice(&p[2..5]);
        }
        // The receive thread owns HDR enable/metadata decoding. This queued
        // event intentionally carries no payload and only signals the callback.
        HDR => {}
        _ => return false,
    }
    *out = value;
    true
}

/// Older hosts may omit the trailing metadata fields. A null output means
/// this host only sends the enable byte.
#[no_mangle]
pub unsafe extern "C" fn pl_feedback_hdr(
    bytes: *const u8,
    length: usize,
    enabled: *mut bool,
    metadata: *mut [u16; HDR_FIELD_COUNT],
) -> bool {
    if bytes.is_null() || length == 0 || enabled.is_null() {
        return false;
    }
    let body = slice::from_raw_parts(bytes, length);
    *enabled = body[0] != 0;
    if let Some(metadata) = metadata.as_mut() {
        metadata.fill(0);
        for (field, pair) in metadata.iter_mut().zip(body[1..].chunks_exact(2)) {
            *field = u16::from_le_bytes([pair[0], pair[1]]);
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hdr_accepts_legacy_partial_and_extended_metadata() {
        let mut packet = [0; 31];
        packet[0] = 1;
        for (i, chunk) in packet[1..].chunks_exact_mut(2).enumerate() {
            chunk.copy_from_slice(&(0x1200 + i as u16).to_le_bytes());
        }
        let mut enabled = false;
        let mut metadata = [0xffff; HDR_FIELD_COUNT];
        unsafe {
            assert!(pl_feedback_hdr(packet.as_ptr(), 6, &mut enabled, &mut metadata));
            assert!(enabled);
            assert_eq!(&metadata[..2], &[0x1200, 0x1201]);
            assert!(metadata[2..].iter().all(|&field| field == 0));
            assert!(pl_feedback_hdr(packet.as_ptr(), packet.len(), &mut enabled, &mut metadata));
            assert_eq!(metadata, core::array::from_fn(|i| 0x1200 + i as u16));
            assert!(pl_feedback_hdr([0u8].as_ptr(), 1, &mut enabled, core::ptr::null_mut()));
            assert!(!enabled);
            assert!(!pl_feedback_hdr(packet.as_ptr(), 0, &mut enabled, &mut metadata));
            assert!(!enabled);
            assert_eq!(metadata[12], 0x120c);
        }
    }

    #[test]
    fn maps_runtime_packet_ids_and_parses_feedback() {
        let ids = [0x1401, 0x1402, 0x1403, 0x1404, 0x1405];
        unsafe {
            assert_eq!(pl_feedback_kind(ids[0], ids.as_ptr()), RUMBLE);
            assert_eq!(pl_feedback_kind(ids[4], ids.as_ptr()), HDR);
            assert_eq!(pl_feedback_kind(0xffff, ids.as_ptr()), -1);
            let unused = [0xffff; 5];
            assert_eq!(pl_feedback_kind(0xffff, unused.as_ptr()), -1);
            let payload = [9, 8, 7, 6, 0x34, 0x12, 0x78, 0x56, 0xbc, 0x9a];
            let mut decoded = Feedback::default();
            assert!(pl_feedback_parse(
                RUMBLE,
                payload.as_ptr(),
                payload.len(),
                &mut decoded
            ));
            assert_eq!(
                (decoded.controller, decoded.first, decoded.second),
                (0x1234, 0x5678, 0x9abc)
            );
            assert!(!pl_feedback_parse(
                RUMBLE,
                payload.as_ptr(),
                9,
                &mut decoded
            ));
            assert!(pl_feedback_can_collapse(RUMBLE, 2, RUMBLE, 2));
            assert!(!pl_feedback_can_collapse(RUMBLE, 2, RUMBLE, 3));
            assert!(pl_feedback_can_collapse(HDR, 0, HDR, 0xffff));
            assert!(!pl_feedback_can_collapse(MOTION, 2, MOTION, 2));
            assert!(!pl_feedback_can_collapse(RUMBLE, 2, TRIGGER, 2));
        }
    }

    #[test]
    fn android_dispatch_abi_returns_route_and_feedback_kind() {
        let ids = [0x010b, u16::MAX, u16::MAX, u16::MAX, 0x010e];
        let mut route = super::super::client_control_route::ControlRoute::default();
        unsafe {
            assert!(pl_android_control_route(
                0x010e,
                ids.as_ptr(),
                0x0100,
                0x55a1,
                &mut route,
            ));
            assert_eq!(route.flags, 2 | 4);
            assert_eq!(route.feedback_kind, HDR);
            assert!(!pl_android_control_route(
                0x010e,
                core::ptr::null(),
                0x0100,
                0x55a1,
                &mut route,
            ));
            assert!(!pl_android_control_route(
                0x010e,
                ids.as_ptr(),
                0x0100,
                0x55a1,
                core::ptr::null_mut(),
            ));
        }
    }

    #[test]
    fn parses_each_feedback_shape_and_rejects_unknown_kind() {
        unsafe {
            let mut decoded = Feedback::default();
            let trigger = [1, 0, 2, 0, 3, 0];
            assert!(pl_feedback_parse(
                TRIGGER,
                trigger.as_ptr(),
                trigger.len(),
                &mut decoded
            ));
            assert_eq!(
                (decoded.controller, decoded.first, decoded.second),
                (1, 2, 3)
            );
            let motion = [4, 0, 5, 0, 6];
            assert!(pl_feedback_parse(
                MOTION,
                motion.as_ptr(),
                motion.len(),
                &mut decoded
            ));
            assert_eq!(
                (decoded.controller, decoded.first, decoded.motion_type),
                (4, 5, 6)
            );
            let led = [7, 0, 11, 12, 13];
            assert!(pl_feedback_parse(
                LED,
                led.as_ptr(),
                led.len(),
                &mut decoded
            ));
            assert_eq!(decoded.rgb, [11, 12, 13]);
            let hdr = [1, 2, 3, 4];
            assert!(pl_feedback_parse(
                HDR,
                hdr.as_ptr(),
                hdr.len(),
                &mut decoded
            ));
            assert!(!pl_feedback_parse(42, std::ptr::null(), 0, &mut decoded));
        }
    }
}
