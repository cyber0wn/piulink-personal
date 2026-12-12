// The native adapter owns queue, socket and thread handles throughout shutdown.
#[repr(u32)]
enum Worker {
    LossStats,
    RequestIdr,
    Receive,
    Callback,
    InvalidateRefs,
}

#[repr(C)]
pub struct ControlStopOps {
    notify_workers: extern "C" fn(),
    shutdown_tcp: extern "C" fn(),
    worker: extern "C" fn(u32, bool),
    rfi_enabled: extern "C" fn() -> bool,
    disconnect_peer: extern "C" fn(),
    destroy_host: extern "C" fn(),
    close_tcp: extern "C" fn(),
}

#[no_mangle]
pub extern "C" fn pl_android_control_stop(ops: &ControlStopOps) {
    use Worker::*;
    (ops.notify_workers)();
    (ops.shutdown_tcp)();

    // Signal every regular worker before joining any of them.
    for join in [false, true] {
        for worker in [LossStats, RequestIdr, Receive, Callback] {
            (ops.worker)(worker as u32, join);
        }
    }
    if (ops.rfi_enabled)() {
        (ops.worker)(InvalidateRefs as u32, false);
        (ops.worker)(InvalidateRefs as u32, true);
    }

    // Drain final outbound input (including key releases) before freeing ENet.
    (ops.disconnect_peer)();
    (ops.destroy_host)();
    (ops.close_tcp)();
}
