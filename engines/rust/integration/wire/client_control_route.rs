const CONTROL_ROUTE_ACK: u32 = 1;
const CONTROL_ROUTE_HDR: u32 = 2;
const CONTROL_ROUTE_ASYNC: u32 = 4;
const CONTROL_ROUTE_TERMINATION: u32 = 8;
const RUMBLE: i32 = 6;
const HDR: i32 = 8;
const TRIGGER: i32 = 9;
const MOTION: i32 = 10;
const LED: i32 = 11;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ControlRoute {
    pub flags: u32,
    pub feedback_kind: i32,
}

impl Default for ControlRoute {
    fn default() -> Self {
        Self {
            flags: 0,
            feedback_kind: -1,
        }
    }
}

pub fn feedback_kind(packet_type: u16, types: &[u16; 5]) -> i32 {
    match types
        .iter()
        .position(|&t| t != u16::MAX && t == packet_type)
    {
        Some(0) => RUMBLE,
        Some(1) => TRIGGER,
        Some(2) => MOTION,
        Some(3) => LED,
        Some(4) => HDR,
        _ => -1,
    }
}

/// Classify an authenticated control message against the active server's
/// packet table while leaving its payload and native callback handling intact.
pub fn control_route(
    packet_type: u16,
    types: &[u16; 5],
    termination_type: u16,
    ack_type: u16,
) -> ControlRoute {
    let kind = feedback_kind(packet_type, types);
    let mut flags = 0;
    if packet_type == ack_type {
        flags |= CONTROL_ROUTE_ACK;
    }
    if types[4] != u16::MAX && packet_type == types[4] {
        flags |= CONTROL_ROUTE_HDR;
    }
    if kind >= 0 {
        flags |= CONTROL_ROUTE_ASYNC;
    }
    if termination_type != u16::MAX && packet_type == termination_type {
        flags |= CONTROL_ROUTE_TERMINATION;
    }
    ControlRoute {
        flags,
        feedback_kind: kind,
    }
}

/// C ABI used by the Windows and Android native adapters after the packet has
/// been authenticated and converted to host byte order.
///
/// `types` must point to exactly five readable `u16` packet IDs and `out` must
/// point to a writable `ControlRoute`. Native adapters retain payload parsing,
/// callback invocation, and packet ownership.
#[no_mangle]
pub unsafe extern "C" fn pl_client_control_route(
    packet_type: u16,
    types: *const u16,
    termination_type: u16,
    ack_type: u16,
    out: *mut ControlRoute,
) -> bool {
    if types.is_null() || out.is_null() {
        return false;
    }
    let types = std::slice::from_raw_parts(types, 5);
    let ids = [types[0], types[1], types[2], types[3], types[4]];
    out.write(control_route(packet_type, &ids, termination_type, ack_type));
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn android_control_routes_match_runtime_generation_tables() {
        let gen3 = [u16::MAX; 5];
        let gen4 = [u16::MAX; 5];
        let gen5 = [u16::MAX; 5];
        let gen7 = [0x010b, u16::MAX, u16::MAX, u16::MAX, 0x010e];
        let gen7_enc = [0x010b, 0x5500, 0x5501, 0x5502, 0x010e];

        assert_eq!(
            control_route(0x010b, &gen7, 0x0100, 0x55a1),
            ControlRoute {
                flags: CONTROL_ROUTE_ASYNC,
                feedback_kind: RUMBLE,
            }
        );
        assert_eq!(
            control_route(0x010e, &gen7, 0x0100, 0x55a1),
            ControlRoute {
                flags: CONTROL_ROUTE_HDR | CONTROL_ROUTE_ASYNC,
                feedback_kind: HDR,
            }
        );
        let duplicate_feedback = [0x010e, u16::MAX, u16::MAX, u16::MAX, 0x010e];
        assert_eq!(
            control_route(0x010e, &duplicate_feedback, 0x0100, 0x55a1),
            ControlRoute {
                flags: CONTROL_ROUTE_HDR | CONTROL_ROUTE_ASYNC,
                feedback_kind: RUMBLE,
            }
        );
        assert_eq!(
            control_route(0x0100, &gen7, 0x0100, 0x55a1),
            ControlRoute {
                flags: CONTROL_ROUTE_TERMINATION,
                feedback_kind: -1,
            }
        );
        assert_eq!(
            control_route(0x55a1, &gen7_enc, 0x0109, 0x55a1),
            ControlRoute {
                flags: CONTROL_ROUTE_ACK,
                feedback_kind: -1,
            }
        );
        assert_eq!(
            control_route(0x5501, &gen7_enc, 0x0109, 0x55a1),
            ControlRoute {
                flags: CONTROL_ROUTE_ASYNC,
                feedback_kind: MOTION,
            }
        );

        // Gen3/4/5 do not advertise these events. Their -1 entries become
        // 0xffff in the C table and must not match a wire packet type.
        for types in [&gen3, &gen4, &gen5] {
            assert_eq!(
                control_route(u16::MAX, types, u16::MAX, 0x55a1),
                ControlRoute::default()
            );
        }
        assert_eq!(
            control_route(0x0100, &gen7, u16::MAX, 0x55a1),
            ControlRoute::default()
        );
    }

    #[test]
    fn c_abi_returns_the_same_shared_route_and_guards_null_pointers() {
        let types = [0x010b, 0x5500, 0x5501, 0x5502, 0x010e];
        let mut out = ControlRoute::default();
        unsafe {
            assert!(pl_client_control_route(
                0x5501,
                types.as_ptr(),
                0x0109,
                0x55a1,
                &mut out,
            ));
            assert_eq!(out, control_route(0x5501, &types, 0x0109, 0x55a1));
            assert!(!pl_client_control_route(
                0x5501,
                std::ptr::null(),
                0x0109,
                0x55a1,
                &mut out,
            ));
            assert!(!pl_client_control_route(
                0x5501,
                types.as_ptr(),
                0x0109,
                0x55a1,
                std::ptr::null_mut(),
            ));
        }
    }
}
