use std::ffi::c_void;

const NAME_RESOLUTION: i32 = 2;
const RTSP_HANDSHAKE: i32 = 4;
const INPUT_STREAM_START: i32 = 11;
const DEFAULT_RTSP_PORT: u16 = 48010;

#[repr(C)]
pub struct ConnectionOps {
    pub start: unsafe extern "C" fn(*mut c_void, i32) -> i32,
    pub starting: unsafe extern "C" fn(i32),
    pub complete: unsafe extern "C" fn(i32),
    pub failed: unsafe extern "C" fn(i32, i32),
    pub address_ready: unsafe extern "C" fn(),
    pub mouse_move: unsafe extern "C" fn(i16, i16) -> i32,
    pub sleep: unsafe extern "C" fn(u32),
    pub connected: unsafe extern "C" fn(),
}

// The common client serializes start/stop. Native callbacks may query the
// connection but must follow Limelight's lifetime rules for start and stop.
#[no_mangle]
pub unsafe extern "C" fn pl_client_connection_start(
    stage: *mut i32,
    ops: &ConnectionOps,
    context: *mut c_void,
) -> i32 {
    if stage.read() != 0 {
        return -1;
    }
    for next in 1..=INPUT_STREAM_START {
        (ops.starting)(next);
        let error = (ops.start)(context, next);
        if error != 0 {
            (ops.failed)(next, error);
            return error;
        }

        stage.write(next);
        (ops.complete)(next);
        if next == NAME_RESOLUTION {
            (ops.address_ready)();
        }
    }

    // Preserve the legacy wake sequence after input is ready.
    for delta in [1, -1] {
        (ops.mouse_move)(delta, delta);
        (ops.sleep)(10);
    }
    (ops.connected)();
    0
}

#[no_mangle]
pub unsafe extern "C" fn pl_client_connection_unwind(
    stage: *mut i32,
    stop: unsafe extern "C" fn(i32),
) {
    let last = stage.read();
    for completed in (1..=last).rev() {
        if !matches!(completed, NAME_RESOLUTION | RTSP_HANDSHAKE) {
            stop(completed);
        }
        stage.write(completed - 1);
    }
}

#[no_mangle]
pub unsafe extern "C" fn pl_client_connection_resolve(
    rtsp_port: u16,
    resolve: unsafe extern "C" fn(*mut c_void, u16) -> i32,
    sleep: unsafe extern "C" fn(u32),
    context: *mut c_void,
) -> i32 {
    if rtsp_port != DEFAULT_RTSP_PORT {
        let error = resolve(context, rtsp_port);
        if error == 0 {
            return 0;
        }
        sleep(1000);
        return resolve(context, rtsp_port);
    }

    let mut error = 0;
    for port in [47984, 47989, DEFAULT_RTSP_PORT] {
        error = resolve(context, port);
        if error == 0 {
            break;
        }
    }
    error
}

/// Return zero for LAN, otherwise the remote packet-size cap in bytes. The
/// wrapper only invokes this for automatic route selection.
#[no_mangle]
pub extern "C" fn pl_client_connection_packet_cap(nat64: bool, private: bool, ipv4: bool) -> i32 {
    if !nat64 && private {
        0
    } else if nat64 || ipv4 {
        1024
    } else {
        1184
    }
}
