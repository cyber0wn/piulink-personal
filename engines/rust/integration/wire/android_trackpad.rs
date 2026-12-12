use std::mem::{align_of, size_of};

const TAP_TIMEOUT_MS: i64 = 400;
const DRAG_DELAY_MS: i32 = 650;
const TAP_RELEASE_DELAY_MS: i32 = 100;
const MIN_TAP_MOVEMENT: i32 = 20;
const SCROLL_SPEED: i32 = 5;
const LEFT: i32 = 1;
const RIGHT: i32 = 3;

// Read directly by RelativeTouchContext. Keep all fields signed 32-bit and in order.
#[repr(C)]
#[derive(Default, Debug, PartialEq, Eq)]
struct Effect {
    drag_delay: i32,
    release_mask: i32,
    press_button: i32,
    tap_release_delay: i32,
    move_x: i32,
    move_y: i32,
    scroll: i32,
    cancelled: i32,
}

#[derive(Default)]
struct Axis {
    origin: i32,
    last: i32,
    scale: f64,
    remainder: f64,
}

impl Axis {
    fn reset(&mut self, position: i32, scale: f64) {
        *self = Self {
            origin: position,
            last: position,
            scale,
            remainder: 0.0,
        };
    }

    fn delta(&self, position: i32) -> i32 {
        position.wrapping_sub(self.last)
    }

    fn distance_from_origin(&self, position: i32) -> f64 {
        position.wrapping_sub(self.origin) as f64
    }

    fn move_pointer(&mut self, position: i32, speed: f64) -> i32 {
        let distance = self.delta(position);
        self.last = position;
        if distance == 0 {
            return 0;
        }
        let exact = distance as f64 * (self.scale * speed) + self.remainder;
        let pixels = java_round(exact);
        self.remainder = exact - pixels as f64;
        pixels.clamp(i16::MIN as i64, i16::MAX as i64) as i32
    }
}

fn java_round(value: f64) -> i64 {
    // Java Math.round chooses the higher integer for both positive and negative ties.
    let lower = value.floor();
    if value - lower >= 0.5 {
        (lower + 1.0) as i64
    } else {
        lower as i64
    }
}

#[repr(C)]
struct Trackpad {
    effect: Effect,
    action_index: i32,
    reference_width: i32,
    reference_height: i32,
    tap_distance: f64,
    x: Axis,
    y: Axis,
    start_time: i64,
    pointer_count: i32,
    maximum_pointer_count: i32,
    pending_buttons: i32,
    cancelled: bool,
    moved: bool,
    dragging: bool,
    scrolling: bool,
}

impl Trackpad {
    fn new(
        action_index: i32,
        reference_width: i32,
        reference_height: i32,
        touch_slop: i32,
    ) -> Self {
        Self {
            effect: Effect::default(),
            action_index,
            reference_width,
            reference_height,
            tap_distance: MIN_TAP_MOVEMENT.max(touch_slop.saturating_mul(2)) as f64,
            x: Axis::default(),
            y: Axis::default(),
            start_time: 0,
            pointer_count: 0,
            maximum_pointer_count: 0,
            pending_buttons: 0,
            cancelled: false,
            moved: false,
            dragging: false,
            scrolling: false,
        }
    }

    fn set_pointer_count(&mut self, count: i32) {
        if self.pointer_count != count {
            self.x.remainder = 0.0;
            self.y.remainder = 0.0;
        }
        self.pointer_count = count;
        self.maximum_pointer_count = self.maximum_pointer_count.max(count);
    }

    fn down(&mut self, x: i32, y: i32, time: i64, width: i32, height: i32, new_finger: bool) {
        self.x
            .reset(x, self.reference_width as f64 / width.max(1) as f64);
        self.y
            .reset(y, self.reference_height as f64 / height.max(1) as f64);
        if new_finger {
            self.maximum_pointer_count = self.pointer_count;
            self.start_time = time;
            self.cancelled = false;
            self.moved = false;
            self.dragging = false;
            self.scrolling = false;
            if self.action_index == 0 {
                self.effect.drag_delay = DRAG_DELAY_MS;
            }
        }
    }

    fn within_tap_bounds(&self, x: i32, y: i32) -> bool {
        self.x
            .distance_from_origin(x)
            .hypot(self.y.distance_from_origin(y))
            <= self.tap_distance
    }

    fn drag_button(&self) -> i32 {
        if self.action_index == 1 {
            RIGHT
        } else {
            LEFT
        }
    }

    fn tap_button(&self, time: i64) -> i32 {
        if self.cancelled
            || self.moved
            || self.dragging
            || self.scrolling
            || !self.within_tap_bounds(self.x.last, self.y.last)
            || time.wrapping_sub(self.start_time) > TAP_TIMEOUT_MS
        {
            return 0;
        }
        match (
            self.maximum_pointer_count,
            self.pointer_count,
            self.action_index,
        ) {
            (2, 2, _) => RIGHT,
            (1, _, 0) => LEFT,
            _ => 0,
        }
    }

    fn up(&mut self, time: i64) {
        if self.cancelled {
            return;
        }
        self.effect.drag_delay = -1;
        if self.dragging {
            self.effect.release_mask = 1 << self.drag_button();
            self.dragging = false;
            return;
        }
        let button = self.tap_button(time);
        if button != 0 {
            self.effect.press_button = button;
            self.effect.tap_release_delay = TAP_RELEASE_DELAY_MS;
            self.pending_buttons |= 1 << button;
        }
    }

    fn touch_move(&mut self, x: i32, y: i32, speed_percent: i32) {
        if self.cancelled || (x == self.x.last && y == self.y.last) {
            return;
        }
        if !self.moved && !self.dragging && !self.within_tap_bounds(x, y) {
            self.moved = true;
            self.effect.drag_delay = -1;
        }
        self.scrolling = self.action_index == 0 && self.pointer_count == 2 && self.moved;
        if self.action_index != 0 {
            self.x.last = x;
            self.y.last = y;
        } else if self.pointer_count == 2 {
            let dy = self.y.delta(y);
            let steps = dy
                .signum()
                .wrapping_mul(java_round(dy.wrapping_abs() as f64 * self.y.scale) as i32);
            self.x.last = x;
            if steps != 0 {
                self.y.last = y;
                if self.scrolling {
                    self.effect.scroll = steps.wrapping_mul(SCROLL_SPEED) as i16 as i32;
                }
            }
        } else {
            let speed = speed_percent as f64 / 100.0;
            self.effect.move_x = self.x.move_pointer(x, speed);
            self.effect.move_y = self.y.move_pointer(y, speed);
        }
    }

    fn cancel(&mut self) {
        self.cancelled = true;
        self.effect.drag_delay = -1;
        self.effect.release_mask = std::mem::take(&mut self.pending_buttons);
        if self.dragging {
            self.effect.release_mask |= 1 << self.drag_button();
            self.dragging = false;
        }
    }

    fn drag_deadline(&mut self) {
        if !self.cancelled && !self.moved && self.action_index == self.maximum_pointer_count - 1 {
            self.dragging = true;
            self.effect.press_button = self.drag_button();
        }
    }

    fn tap_deadline(&mut self, button: i32) {
        if button == LEFT || button == RIGHT {
            let bit = 1 << button;
            self.effect.release_mask = self.pending_buttons & bit;
            self.pending_buttons &= !bit;
        }
    }
}

fn aligned_state(buffer: *mut u8, capacity: usize) -> Option<*mut Trackpad> {
    if !buffer.is_null()
        && capacity == size_of::<Trackpad>()
        && buffer as usize % align_of::<Trackpad>() == 0
    {
        Some(buffer.cast())
    } else {
        None
    }
}

#[no_mangle]
pub extern "C" fn pl_android_trackpad_state_size() -> i32 {
    size_of::<Trackpad>() as i32
}

// The JNI adapter supplies one private, main-thread-only direct buffer per context.
#[no_mangle]
pub unsafe extern "C" fn pl_android_trackpad_init(
    buffer: *mut u8,
    capacity: usize,
    action_index: i32,
    reference_width: i32,
    reference_height: i32,
    touch_slop: i32,
) -> bool {
    let Some(state) = aligned_state(buffer, capacity) else {
        return false;
    };
    state.write(Trackpad::new(
        action_index,
        reference_width,
        reference_height,
        touch_slop,
    ));
    true
}

#[no_mangle]
pub unsafe extern "C" fn pl_android_trackpad_event(
    buffer: *mut u8,
    capacity: usize,
    kind: i32,
    x: i32,
    y: i32,
    time: i64,
    first_arg: i32,
    second_arg: i32,
    new_finger: bool,
) -> bool {
    let Some(state) = aligned_state(buffer, capacity) else {
        return false;
    };
    let state = &mut *state;
    state.effect = Effect::default();
    match kind {
        1 => state.set_pointer_count(first_arg),
        2 => state.down(x, y, time, first_arg, second_arg, new_finger),
        3 => state.touch_move(x, y, first_arg),
        4 => state.up(time),
        5 => state.cancel(),
        6 => state.drag_deadline(),
        7 => state.tap_deadline(first_arg),
        _ => return false,
    }
    state.effect.cancelled = state.cancelled as i32;
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn down(index: i32, count: i32) -> Trackpad {
        let mut state = Trackpad::new(index, 1280, 720, 8);
        state.set_pointer_count(count);
        state.down(100, 100, 1000, 1280, 720, true);
        state.effect = Effect::default();
        state
    }

    #[test]
    fn either_finger_can_make_one_right_click() {
        for index in [0, 1] {
            let mut state = down(index, 2);
            state.up(1180);
            assert_eq!(state.effect.press_button, RIGHT);
            assert_eq!(state.effect.tap_release_delay, 100);
            state.set_pointer_count(1);
            state.effect = Effect::default();
            state.up(1250);
            assert_eq!(state.effect.press_button, 0);
            state.tap_deadline(RIGHT);
            assert_eq!(state.effect.release_mask, 1 << RIGHT);
            state.tap_deadline(RIGHT);
            assert_eq!(state.effect.release_mask, 0);
        }
    }

    #[test]
    fn tap_timeout_preserves_single_and_two_finger_taps() {
        let mut two = down(0, 2);
        assert_eq!(two.tap_button(1400), RIGHT);
        assert_eq!(two.tap_button(1401), 0);
        two.touch_move(100, 121, 100);
        assert_eq!(two.tap_button(1160), 0);
        let mut one = down(0, 1);
        one.up(1150);
        assert_eq!(one.effect.press_button, LEFT);
        one.cancel();
        assert_eq!(one.effect.release_mask, 1 << LEFT);
    }

    #[test]
    fn scroll_threshold_and_secondary_motion_preserve_protocol() {
        let mut primary = down(0, 2);
        primary.touch_move(100, 120, 400);
        assert_eq!(primary.effect, Effect::default());
        primary.touch_move(100, 124, 400);
        assert_eq!(primary.effect.scroll, 20);
        assert_eq!(primary.effect.drag_delay, -1);
        assert_eq!((primary.effect.move_x, primary.effect.move_y), (0, 0));

        let mut secondary = down(1, 2);
        secondary.touch_move(100, 125, 100);
        assert_eq!(secondary.effect.scroll, 0);
        assert_eq!((secondary.effect.move_x, secondary.effect.move_y), (0, 0));
        assert_eq!(secondary.tap_button(1200), 0);
    }

    #[test]
    fn long_press_releases_on_lift_or_cancel() {
        for cancel in [false, true] {
            let mut state = down(0, 1);
            state.drag_deadline();
            assert_eq!(state.effect.press_button, LEFT);
            assert_eq!(state.effect.tap_release_delay, 0);
            state.effect = Effect::default();
            if cancel {
                state.cancel();
            } else {
                state.up(1800);
            }
            assert_eq!(state.effect.release_mask, 1 << LEFT);
            assert!(!state.dragging);
        }
        let mut two = down(0, 1);
        two.set_pointer_count(2);
        two.drag_deadline();
        assert_eq!(two.effect.press_button, 0);
    }

    #[test]
    fn fine_moves_survive_coalescing_reversal_and_reset() {
        let mut axis = Axis::default();
        axis.reset(0, 1.0);
        let forward: i32 = (1..=40).map(|x| axis.move_pointer(x, 0.125)).sum();
        let reverse: i32 = (0..40).rev().map(|x| axis.move_pointer(x, 0.125)).sum();
        assert_eq!((forward, reverse), (5, -5));

        let mut state = down(0, 1);
        state.touch_move(101, 100, 25);
        assert_eq!(state.x.remainder, 0.25);
        state.set_pointer_count(2);
        assert_eq!(state.x.remainder, 0.0);
        state.down(100, 100, 1100, 1280, 720, false);
        assert_eq!(state.x.remainder, 0.0);
        assert_eq!(state.start_time, 1000);
    }

    #[test]
    fn live_speed_preserves_scale_and_large_moves_do_not_wrap() {
        for speed in [50, 75, 100, 150, 200, 300, 400] {
            let mut state = down(0, 1);
            state.touch_move(200, 100, speed);
            assert_eq!(state.effect.move_x, speed);
            state.touch_move(100, 100, speed);
            assert_eq!(state.effect.move_x, -speed);
        }
        let mut axis = Axis::default();
        axis.reset(0, 1.0);
        assert_eq!(axis.move_pointer(20000, 4.0), i16::MAX as i32);
        assert_eq!(axis.move_pointer(0, 4.0), i16::MIN as i32);
        assert_eq!(axis.move_pointer(0, 4.0), 0);
        assert_eq!(java_round(-0.5), 0);
        assert_eq!(java_round(0.49999999999999994), 0);
    }

    #[test]
    fn ffi_effect_packet_is_stable_and_cancel_prevents_late_drag() {
        use std::mem::MaybeUninit;
        let mut state = MaybeUninit::<Trackpad>::uninit();
        let bytes = state.as_mut_ptr().cast::<u8>();
        let size = pl_android_trackpad_state_size() as usize;
        unsafe {
            assert!(!pl_android_trackpad_init(bytes, size - 1, 0, 1280, 720, 8));
            assert!(pl_android_trackpad_init(bytes, size, 0, 1280, 720, 8));
            assert!(pl_android_trackpad_event(
                bytes, size, 1, 0, 0, 0, 1, 0, false
            ));
            assert!(pl_android_trackpad_event(
                bytes, size, 2, 0, 0, 1, 1280, 720, true
            ));
            let effect = || *bytes.cast::<[i32; 8]>();
            assert_eq!(effect(), [650, 0, 0, 0, 0, 0, 0, 0]);
            assert!(pl_android_trackpad_event(
                bytes, size, 5, 0, 0, 0, 0, 0, false
            ));
            assert_eq!(effect(), [-1, 0, 0, 0, 0, 0, 0, 1]);
            assert!(pl_android_trackpad_event(
                bytes, size, 6, 0, 0, 0, 0, 0, false
            ));
            assert_eq!(effect(), [0, 0, 0, 0, 0, 0, 0, 1]);
        }
    }
}
