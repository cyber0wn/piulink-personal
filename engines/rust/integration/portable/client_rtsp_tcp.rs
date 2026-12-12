use std::{ffi::c_void, slice};

const INVALID_SOCKET: usize = usize::MAX;
const WSAECONNREFUSED: i32 = 10061;
const WSAETIMEDOUT: i32 = 10060;
const WSAECONNRESET: i32 = 10054;
const CONNECT_SECONDS: i32 = 10;
const RETRY_MS: u32 = 500;
const RECEIVE_MS: i32 = 15_000;
const SEND_CHUNK: usize = 536;
const RECEIVE_CHUNK: usize = 16_384;
const MAX_REPLY: usize = 1024 * 1024;

#[repr(C)]
pub struct Operations {
    pub connect: extern "C" fn(*mut c_void, i32, &mut i32) -> usize,
    pub interrupted: extern "C" fn(*mut c_void) -> bool,
    pub wait_retry: extern "C" fn(*mut c_void, u32),
    pub seal: extern "C" fn(*mut c_void, &mut i32) -> *mut u8,
    pub release: extern "C" fn(*mut c_void, *mut u8),
    pub nodelay: extern "C" fn(*mut c_void, usize),
    pub send: extern "C" fn(*mut c_void, usize, *const u8, i32, &mut i32) -> i32,
    pub readable: extern "C" fn(*mut c_void, usize, i32, &mut i32) -> i32,
    pub read: extern "C" fn(*mut c_void, usize, *mut u8, i32, &mut i32) -> i32,
    pub finish: extern "C" fn(*mut c_void, usize, *mut u8, i32) -> bool,
    pub close: extern "C" fn(*mut c_void, usize),
}

// Preserve the native success flag and socket error. Negative outcomes let
// the adapter keep the established Qt diagnostics for each transport failure.
const COMPLETE: i32 = 1;
const FAILED: i32 = 0;
const SEND_FAILED: i32 = -1;
const TIMEOUT: i32 = -2;
const POLL_FAILED: i32 = -3;
const READ_FAILED: i32 = -4;
const BUFFER_FAILED: i32 = -5;

/// The callbacks must operate on the given context and obey their C ABI.
/// `seal` returns readable storage for the reported size until `release`.
#[no_mangle]
pub unsafe extern "C" fn pl_client_rtsp_tcp(
    ctx: *mut c_void,
    ops: &Operations,
    error: &mut i32,
) -> i32 {
    *error = -1;
    let retry_count = CONNECT_SECONDS as u32 * 1000 / RETRY_MS;
    let mut retries = 0;
    let socket = loop {
        let socket = (ops.connect)(ctx, CONNECT_SECONDS, error);
        if socket != INVALID_SOCKET {
            break socket;
        }
        if *error != WSAECONNREFUSED {
            return FAILED;
        }
        (ops.wait_retry)(ctx, RETRY_MS);
        if retries == retry_count || (ops.interrupted)(ctx) {
            return FAILED;
        }
        retries += 1;
    };

    let mut length = 0;
    let sealed = (ops.seal)(ctx, &mut length);
    let status = if sealed.is_null() {
        FAILED
    } else {
        let status = if length < 0 {
            FAILED
        } else {
            exchange(
                ctx,
                ops,
                socket,
                slice::from_raw_parts(sealed, length as usize),
                error,
            )
        };
        (ops.release)(ctx, sealed);
        status
    };
    (ops.close)(ctx, socket);
    status
}

fn exchange(
    ctx: *mut c_void,
    ops: &Operations,
    socket: usize,
    request: &[u8],
    error: &mut i32,
) -> i32 {
    (ops.nodelay)(ctx, socket);
    for chunk in request.chunks(SEND_CHUNK) {
        let mut pending = chunk;
        while !pending.is_empty() {
            let sent = (ops.send)(ctx, socket, pending.as_ptr(), pending.len() as i32, error);
            if sent <= 0 || sent as usize > pending.len() {
                if sent == 0 {
                    *error = WSAECONNRESET;
                }
                return SEND_FAILED;
            }
            pending = &pending[sent as usize..];
        }
    }

    let mut reply = Vec::new();
    let mut scratch = [0; RECEIVE_CHUNK];
    loop {
        let available = RECEIVE_CHUNK - reply.len() % RECEIVE_CHUNK;
        match (ops.readable)(ctx, socket, RECEIVE_MS, error) {
            0 => {
                *error = WSAETIMEDOUT;
                return TIMEOUT;
            }
            r if r < 0 => return POLL_FAILED,
            _ => {}
        }
        match (ops.read)(ctx, socket, scratch.as_mut_ptr(), available as i32, error) {
            0 => {
                return if (ops.finish)(ctx, socket, reply.as_mut_ptr(), reply.len() as i32) {
                    COMPLETE
                } else {
                    FAILED
                };
            }
            n if n < 0 => return READ_FAILED,
            n => {
                let size = n as usize;
                if size > available
                    || size > MAX_REPLY - reply.len()
                    || reply.try_reserve(size).is_err()
                {
                    return BUFFER_FAILED;
                }
                reply.extend_from_slice(&scratch[..size]);
            }
        }
    }
}
