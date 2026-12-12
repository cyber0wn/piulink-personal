//! Android producer-side coalescing. The caller holds the native input mutex.

use crate::pointer::{pl_pointer_absolute, pl_pointer_relative, pl_pointer_scroll};

const MOUSE_CHANNEL: u8 = 0x03;
const SENSOR_CHANNEL_BASE: u8 = 0x20;
const SENSOR_MAGIC: u32 = 0x55000006;
const MAX_GAMEPADS: u8 = 16;
const WHEEL_DELTA: i16 = 120;
const ALLOCATION_FAILED: i32 = -1;
// LI_ERR_UNSUPPORTED from the public Moonlight ABI.
const UNSUPPORTED: i32 = -5501;

type Enqueue = extern "C" fn(*const u8, usize, u8) -> i32;

#[repr(C)]
#[derive(Default)]
struct Relative {
    x: i32,
    y: i32,
    pending: bool,
}

#[repr(C)]
#[derive(Default)]
struct Absolute {
    x: i16,
    y: i16,
    width: i16,
    height: i16,
    pending: bool,
}

#[repr(C)]
#[derive(Default, Copy, Clone)]
struct Sensor {
    axes: [f32; 3],
    pending: bool,
}

#[repr(C)]
pub struct AndroidInputState {
    relative: Relative,
    absolute: Absolute,
    sensors: [[Sensor; 2]; MAX_GAMEPADS as usize],
    position: [f32; 2],
    wheel: i32,
}

fn queue_latest(pending: &mut bool, report: &[u8], channel: u8, enqueue: Enqueue) -> i32 {
    if *pending {
        return 0;
    }
    let status = enqueue(report.as_ptr(), report.len(), channel);
    *pending = status == 0;
    status
}

#[no_mangle]
pub extern "C" fn pl_android_input_state_reset(state: &mut AndroidInputState) {
    *state = AndroidInputState {
        relative: Relative::default(),
        absolute: Absolute::default(),
        sensors: [[Sensor::default(); 2]; MAX_GAMEPADS as usize],
        position: [0.5; 2],
        wheel: 0,
    };
}

#[no_mangle]
pub extern "C" fn pl_android_input_enqueue_relative(
    state: &mut AndroidInputState,
    x: i16,
    y: i16,
    modern: bool,
    enqueue: Enqueue,
) -> i32 {
    if x == 0 && y == 0 {
        return 0;
    }
    let relative = &mut state.relative;
    relative.x = relative.x.saturating_add(i32::from(x));
    relative.y = relative.y.saturating_add(i32::from(y));
    let mut report = [0; 12];
    pl_pointer_relative(&mut report, &mut 0, &mut 0, modern);
    queue_latest(&mut relative.pending, &report, MOUSE_CHANNEL, enqueue)
}

#[no_mangle]
pub extern "C" fn pl_android_input_take_relative(
    state: &mut AndroidInputState,
    report: &mut [u8; 12],
    modern: bool,
    more: &mut bool,
) -> bool {
    let relative = &mut state.relative;
    if relative.x == 0 && relative.y == 0 {
        relative.pending = false;
        return false;
    }
    *more = pl_pointer_relative(report, &mut relative.x, &mut relative.y, modern);
    true
}

fn normalized(coordinate: i16, dimension: i16) -> f32 {
    let edge = dimension.saturating_sub(1);
    if edge <= 0 {
        return 0.0;
    }
    f32::from(coordinate.clamp(0, edge)) / f32::from(edge)
}

fn relative_position(previous: f32, delta: i16, dimension: i16) -> i16 {
    let old = (previous * f32::from(dimension)) as i16;
    (i32::from(old) + i32::from(delta)).clamp(0, i32::from(dimension.max(0))) as i16
}

#[no_mangle]
pub extern "C" fn pl_android_input_enqueue_position(
    state: &mut AndroidInputState,
    mut x: i16,
    mut y: i16,
    width: i16,
    height: i16,
    relative: bool,
    enqueue: Enqueue,
) -> i32 {
    if relative {
        x = relative_position(state.position[0], x, width);
        y = relative_position(state.position[1], y, height);
    }
    let absolute = &mut state.absolute;
    absolute.x = x;
    absolute.y = y;
    absolute.width = width;
    absolute.height = height;

    let mut report = [0; 18];
    pl_pointer_absolute(&mut report, 0, 0, 1, 1);
    let status = queue_latest(&mut absolute.pending, &report, MOUSE_CHANNEL, enqueue);
    // An offer failure still updates the legacy virtual position. Allocation
    // failure leaves it at its last position for the next relative update.
    if status != ALLOCATION_FAILED {
        state.position = [normalized(x, width), normalized(y, height)];
    }
    status
}

#[no_mangle]
pub extern "C" fn pl_android_input_take_position(
    state: &mut AndroidInputState,
    report: &mut [u8; 18],
) {
    let absolute = &mut state.absolute;
    pl_pointer_absolute(
        report,
        i32::from(absolute.x),
        i32::from(absolute.y),
        i32::from(absolute.width),
        i32::from(absolute.height),
    );
    absolute.pending = false;
}

#[no_mangle]
pub extern "C" fn pl_android_input_enqueue_sensor(
    state: &mut AndroidInputState,
    controller: u8,
    motion: u8,
    x: f32,
    y: f32,
    z: f32,
    supported: bool,
    enqueue: Enqueue,
) -> i32 {
    if !matches!(motion, 1 | 2) {
        return -3;
    }
    if !supported {
        return UNSUPPORTED;
    }
    let controller = controller % MAX_GAMEPADS;
    let sensor = &mut state.sensors[controller as usize][motion as usize - 1];
    sensor.axes = [x, y, z];

    let mut report = [0; 24];
    report[..4].copy_from_slice(&20u32.to_be_bytes());
    report[4..8].copy_from_slice(&SENSOR_MAGIC.to_le_bytes());
    report[8] = controller;
    report[9] = motion;
    queue_latest(
        &mut sensor.pending,
        &report,
        SENSOR_CHANNEL_BASE + controller,
        enqueue,
    )
}

#[no_mangle]
pub extern "C" fn pl_android_input_take_sensor(
    state: &mut AndroidInputState,
    controller: u8,
    motion: u8,
    axes: &mut [f32; 3],
) {
    if controller < MAX_GAMEPADS && matches!(motion, 1 | 2) {
        let sensor = &mut state.sensors[controller as usize][motion as usize - 1];
        *axes = sensor.axes;
        sensor.pending = false;
    }
}

fn queue_wheel(amount: i16, modern: bool, enqueue: Enqueue) -> i32 {
    let mut report = [0; 14];
    pl_pointer_scroll(&mut report, amount, modern);
    enqueue(report.as_ptr(), report.len(), MOUSE_CHANNEL)
}

#[no_mangle]
pub extern "C" fn pl_android_input_enqueue_wheel(
    state: &mut AndroidInputState,
    amount: i16,
    modern: bool,
    batched: bool,
    enqueue: Enqueue,
) -> i32 {
    if amount == 0 {
        return 0;
    }
    if !batched {
        return queue_wheel(amount, modern, enqueue);
    }
    if state.wheel.signum() == -i32::from(amount.signum()) {
        state.wheel = 0;
    }
    state.wheel = state.wheel.saturating_add(i32::from(amount));
    while state.wheel.unsigned_abs() >= WHEEL_DELTA as u32 {
        let click = if state.wheel > 0 {
            WHEEL_DELTA
        } else {
            -WHEEL_DELTA
        };
        let status = queue_wheel(click, modern, enqueue);
        if status != 0 {
            return status;
        }
        state.wheel -= i32::from(click);
    }
    0
}
