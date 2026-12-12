use std::{ffi::c_void, ptr, slice};

const RECEIVE_MS: u32 = 15_000;
const MAX_REPLY: usize = 1024 * 1024;
const COMPLETE: i32 = 1;
const FAILED: i32 = 0;
const HEADER_RECEIVE: i32 = -1;
const PAYLOAD_RECEIVE: i32 = -2;
const HEADER_BUFFER: i32 = -3;
const PAYLOAD_BUFFER: i32 = -4;
const PARSE: i32 = -5;
const ENCRYPTED: i32 = -6;

#[repr(C)]
pub struct Packet {
    owner: *mut c_void,
    bytes: *const u8,
    length: usize,
}

#[repr(C)]
pub struct Operations {
    pub serialize: unsafe extern "C" fn(*mut c_void, &mut i32) -> *mut u8,
    pub free_serialized: unsafe extern "C" fn(*mut u8),
    pub create_packet: unsafe extern "C" fn(*const u8, usize) -> *mut c_void,
    pub queue: unsafe extern "C" fn(*mut c_void) -> bool,
    pub flush: unsafe extern "C" fn(),
    pub receive: unsafe extern "C" fn(u32, &mut Packet, &mut i32) -> bool,
    pub destroy_packet: unsafe extern "C" fn(*mut c_void),
    pub parse: unsafe extern "C" fn(*mut c_void, *mut u8, i32) -> bool,
}

/// The native operations own ENet objects. A successful queue takes ownership,
/// and a successful receive lends contiguous bytes until destroy_packet.
/// The optional request payload must remain readable throughout this call.
#[no_mangle]
pub unsafe extern "C" fn pl_client_rtsp_enet(
    context: *mut c_void,
    ops: &Operations,
    payload: *const u8,
    payload_len: i32,
    expects_payload: bool,
    encrypted: bool,
    socket_error: &mut i32,
) -> i32 {
    if encrypted {
        return ENCRYPTED;
    }
    if !payload.is_null() && payload_len < 0 {
        return FAILED;
    }
    let mut length = 0;
    let header = (ops.serialize)(context, &mut length);
    if header.is_null() {
        return FAILED;
    }
    let status = if length < 0 {
        FAILED
    } else {
        exchange(
            context,
            ops,
            header,
            length as usize,
            payload,
            payload_len,
            expects_payload,
            socket_error,
        )
    };
    (ops.free_serialized)(header);
    status
}

unsafe fn send(ops: &Operations, bytes: *const u8, length: usize) -> bool {
    let packet = (ops.create_packet)(bytes, length);
    if packet.is_null() {
        return false;
    }
    if !(ops.queue)(packet) {
        (ops.destroy_packet)(packet);
        return false;
    }
    (ops.flush)();
    true
}

unsafe fn exchange(
    context: *mut c_void,
    ops: &Operations,
    header: *const u8,
    header_len: usize,
    payload: *const u8,
    payload_len: i32,
    expects_payload: bool,
    socket_error: &mut i32,
) -> i32 {
    if !send(ops, header, header_len)
        || (!payload.is_null() && !send(ops, payload, payload_len as usize))
    {
        return FAILED;
    }

    let mut reply = Vec::new();
    let receives = [
        (HEADER_RECEIVE, HEADER_BUFFER),
        (PAYLOAD_RECEIVE, PAYLOAD_BUFFER),
    ];
    for (receive_error, buffer_error) in receives.into_iter().take(1 + usize::from(expects_payload))
    {
        let mut packet = Packet {
            owner: ptr::null_mut(),
            bytes: ptr::null(),
            length: 0,
        };
        if !(ops.receive)(RECEIVE_MS, &mut packet, socket_error) {
            return receive_error;
        }
        let readable = packet.length == 0 || !packet.bytes.is_null();
        let appended = readable
            && packet.length <= MAX_REPLY - reply.len()
            && reply.try_reserve(packet.length).is_ok();
        if appended && packet.length != 0 {
            reply.extend_from_slice(slice::from_raw_parts(packet.bytes, packet.length));
        }
        (ops.destroy_packet)(packet.owner);
        if !appended {
            return buffer_error;
        }
    }

    if (ops.parse)(context, reply.as_mut_ptr(), reply.len() as i32) {
        COMPLETE
    } else {
        PARSE
    }
}
