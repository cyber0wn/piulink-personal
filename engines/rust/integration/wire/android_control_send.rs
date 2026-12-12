use std::ffi::c_void;

#[repr(C)]
pub struct ControlSendOps {
    service: extern "C" fn() -> i32,
    pending: extern "C" fn(*mut c_void) -> bool,
    yield_one_ms: extern "C" fn(),
    report_slow: extern "C" fn(),
}

// The caller holds the ENet lock on entry and return. Callback operations
// are synchronous; the wait releases the lock so the receive thread can run.
#[no_mangle]
pub extern "C" fn pl_android_control_service_send(
    ops: &ControlSendOps,
    packet: *mut c_void,
    reliable: bool,
) -> i32 {
    let mut result = (ops.service)();
    if reliable {
        for _ in 0..10 {
            if result < 0 || !(ops.pending)(packet) {
                break;
            }
            (ops.yield_one_ms)();
            result = (ops.service)();
        }
        if result >= 0 && (ops.pending)(packet) {
            (ops.report_slow)();
        }
    }
    result
}
