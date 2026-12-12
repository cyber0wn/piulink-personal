//! Receive, admit and dispatch Android's ENet control packets in stream order.

use crate::{
    android_control_poll::{
        pl_control_poll_plan, pl_control_poll_timeout, pl_control_timeout_result,
        REMOVE_DISCONNECT_INTERCEPT, TERMINATE_ON_TIMEOUT, WAIT_FOR_READABLE,
    },
    android_feedback::pl_feedback_hdr,
    client_control_route::control_route,
    feedback::pl_latest_frame,
};
use core::{ffi::c_void, ptr, slice};

const RECEIVE: i32 = 3;
const DISCONNECT: i32 = 2;
const ENCRYPTED: u16 = 1;
const ENCRYPTED_HEADER_LEN: usize = 8;
const CONTROL_HEADER_LEN: usize = 2;
const ACK_TYPE: u16 = 0x55a1;
const ACK: u32 = 1;
const HDR: u32 = 2;
const ASYNC: u32 = 4;
const TERMINATION: u32 = 8;
const HDR_FIELDS: usize = 13;

#[repr(u8)]
enum Notice {
    Runt,
    EncryptedRunt,
    Unencrypted,
    DecryptFailed,
    ExtendedTermination,
    ShortTermination,
    RuntTermination,
    Timeout,
    Failed,
    Disconnected,
}

#[repr(C)]
pub struct Config {
    feedback_types: [u16; 5],
    termination: u16,
    modern: bool,
    encrypted: bool,
    sunshine: bool,
}

#[repr(C)]
pub struct Event {
    packet: *mut c_void,
    data: *mut u8,
    length: usize,
    kind: i32,
    wait_ms: u32,
    disconnect_pending: bool,
    has_intercept: bool,
}

impl Event {
    fn new() -> Self {
        Self {
            packet: ptr::null_mut(),
            data: ptr::null_mut(),
            length: 0,
            kind: 0,
            wait_ms: 0,
            disconnect_pending: false,
            has_intercept: false,
        }
    }
}

#[repr(C)]
pub struct Ops {
    interrupted: extern "C" fn() -> bool,
    lock: extern "C" fn(),
    unlock: extern "C" fn(),
    service: unsafe extern "C" fn(u32, *mut Event) -> i32,
    wait_readable: extern "C" fn(u32),
    remove_intercept: extern "C" fn(),
    socket_error: extern "C" fn() -> i32,
    open: unsafe extern "C" fn(*mut u8, i32, *mut i32) -> *mut u8,
    release_packet: unsafe extern "C" fn(*mut c_void, bool),
    release_payload: unsafe extern "C" fn(*mut c_void),
    log: extern "C" fn(u8, u32),
    ack: extern "C" fn(u32, i32),
    hdr: unsafe extern "C" fn(bool, *const u16),
    queue_async: unsafe extern "C" fn(*mut u8, i32, i32),
    disconnect_now: extern "C" fn(),
    terminated: extern "C" fn(i32),
}

struct Envelope<'a> {
    event: Event,
    ops: &'a Ops,
    detached: bool,
}

impl Drop for Envelope<'_> {
    fn drop(&mut self) {
        if !self.event.packet.is_null() {
            unsafe { (self.ops.release_packet)(self.event.packet, self.detached) };
        }
    }
}

struct Payload<'a> {
    data: *mut u8,
    len: i32,
    ops: &'a Ops,
}

impl Drop for Payload<'_> {
    fn drop(&mut self) {
        unsafe { (self.ops.release_payload)(self.data.cast()) };
    }
}

fn log(ops: &Ops, notice: Notice, value: u32) {
    (ops.log)(notice as u8, value);
}

unsafe fn admit(event: Event, encrypted: bool, ops: &Ops) -> Option<Payload<'_>> {
    let mut packet = Envelope {
        event,
        ops,
        detached: false,
    };
    let length = packet.event.length;
    let data = packet.event.data;
    if data.is_null() || !(CONTROL_HEADER_LEN..=i32::MAX as usize).contains(&length) {
        log(ops, Notice::Runt, length as u32);
        return None;
    }

    let payload = if encrypted {
        let kind = u16::from_le_bytes([data.read(), data.add(1).read()]);
        if kind != ENCRYPTED {
            log(ops, Notice::Unencrypted, u32::from(kind));
            return None;
        }
        if length < ENCRYPTED_HEADER_LEN {
            log(ops, Notice::EncryptedRunt, length as u32);
            return None;
        }
        let mut len = 0;
        let data = (ops.open)(data, length as i32, &mut len);
        if data.is_null() {
            log(ops, Notice::DecryptFailed, length as u32);
            return None;
        }
        let payload = Payload { data, len, ops };
        if len < CONTROL_HEADER_LEN as i32 {
            log(ops, Notice::DecryptFailed, length as u32);
            return None;
        }
        payload
    } else {
        packet.detached = true;
        Payload {
            data,
            len: length as i32,
            ops,
        }
    };
    drop(packet);
    Some(payload)
}

fn termination(body: &[u8], ops: &Ops) -> Option<i32> {
    let (reason, extended) = match body {
        [a, b, c, d, ..] => (u32::from_be_bytes([*a, *b, *c, *d]), true),
        [a, b, ..] => (u32::from(u16::from_le_bytes([*a, *b])), false),
        _ => {
            log(ops, Notice::RuntTermination, body.len() as u32);
            return None;
        }
    };
    log(
        ops,
        if extended {
            Notice::ExtendedTermination
        } else {
            Notice::ShortTermination
        },
        reason,
    );
    // An intended disconnect before the first video frame is a startup failure.
    let normalized = match (extended, reason) {
        (true, 0x800e9403) => -104,
        (true, 0x800e9302) => -103,
        (true, 0x80030023) | (false, 0x0100) if pl_latest_frame() == 0 => -102,
        (true, 0x80030023) | (false, 0x0100) => 0,
        _ => reason as i32,
    };
    Some(normalized)
}

unsafe fn dispatch(packet: &Payload<'_>, config: &Config, ops: &Ops) -> bool {
    let bytes = slice::from_raw_parts(packet.data, packet.len as usize);
    let kind = u16::from_le_bytes([bytes[0], bytes[1]]);
    let route = control_route(kind, &config.feedback_types, config.termination, ACK_TYPE);
    let body = &bytes[CONTROL_HEADER_LEN..];

    if route.flags & ACK != 0 && body.len() == 8 {
        let operation = u32::from_le_bytes(body[..4].try_into().unwrap());
        if operation < 4 {
            let value = i32::from_le_bytes(body[4..].try_into().unwrap());
            (ops.ack)(operation, value);
        }
    }
    if route.flags & HDR != 0 {
        let mut enabled = false;
        let mut fields = [0u16; HDR_FIELDS];
        let metadata: *mut [u16; HDR_FIELDS] = if config.sunshine {
            &mut fields
        } else {
            ptr::null_mut()
        };
        if !pl_feedback_hdr(body.as_ptr(), body.len(), &mut enabled, metadata) {
            return false;
        }
        (ops.hdr)(enabled, metadata.cast());
    }
    if route.flags & ASYNC != 0 {
        (ops.queue_async)(packet.data, packet.len, route.feedback_kind);
    } else if route.flags & TERMINATION != 0 {
        if let Some(code) = termination(body, ops) {
            (ops.lock)();
            (ops.disconnect_now)();
            (ops.unlock)();
            (ops.terminated)(code);
            return true;
        }
    }
    false
}

/// The native stack owns ENet objects and deallocates through these paired
/// callbacks. This sole receive worker owns each admitted packet to dispatch.
#[no_mangle]
pub unsafe extern "C" fn pl_android_control_receive(config: &Config, ops: &Ops) {
    if !config.modern {
        return;
    }
    while !(ops.interrupted)() {
        let mut event = Event::new();
        (ops.lock)();
        let mut result = (ops.service)(0, &mut event);
        (ops.unlock)();

        if result == 0 {
            let plan = pl_control_poll_plan(event.disconnect_pending, event.has_intercept);
            if plan == WAIT_FOR_READABLE {
                (ops.wait_readable)(event.wait_ms);
                continue;
            }

            (ops.lock)();
            result = (ops.service)(pl_control_poll_timeout(plan), &mut event);
            let action = pl_control_timeout_result(plan, result);
            if action == REMOVE_DISCONNECT_INTERCEPT {
                (ops.remove_intercept)();
            }
            (ops.unlock)();
            match action {
                REMOVE_DISCONNECT_INTERCEPT => continue,
                TERMINATE_ON_TIMEOUT => {
                    log(ops, Notice::Timeout, 0);
                    (ops.terminated)(-1);
                    return;
                }
                _ => {}
            }
        }

        if result < 0 {
            let error = (ops.socket_error)();
            log(ops, Notice::Failed, error as u32);
            (ops.terminated)(error);
            return;
        }
        match event.kind {
            RECEIVE => {
                if let Some(payload) = admit(event, config.encrypted, ops) {
                    if dispatch(&payload, config, ops) {
                        return;
                    }
                }
            }
            DISCONNECT => {
                log(ops, Notice::Disconnected, 0);
                (ops.terminated)(-1);
                return;
            }
            _ => {}
        }
    }
}
