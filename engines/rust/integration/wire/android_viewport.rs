use std::{ffi::c_void, mem, ptr};

#[repr(C)]
struct Viewport {
    // The first four floats are the transform read by Android's view adapter.
    scale: f32,
    x: f32,
    y: f32,
    zoom: f32,
    width: f32,
    height: f32,
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
    manual_x: f32,
    manual_y: f32,
    caret_x: f32,
    caret_y: f32,
    pointer_x: f32,
    pointer_y: f32,
    keyboard: bool,
    center_caret: bool,
}

impl Default for Viewport {
    fn default() -> Self {
        Self {
            scale: 1.0,
            x: 0.0,
            y: 0.0,
            zoom: 1.0,
            width: 0.0,
            height: 0.0,
            left: 0.0,
            top: 0.0,
            right: 0.0,
            bottom: 0.0,
            manual_x: 0.0,
            manual_y: 0.0,
            caret_x: f32::NAN,
            caret_y: 0.0,
            pointer_x: f32::NAN,
            pointer_y: 0.0,
            keyboard: false,
            center_caret: false,
        }
    }
}

impl Viewport {
    fn capture_changed(&mut self) {
        self.pointer_x = f32::NAN;
        self.caret_x = f32::NAN;
        self.center_caret = true;
        self.manual_x = (self.left + self.right - self.width * self.zoom) / 2.0;
        self.manual_y = (self.top + self.bottom - self.height * self.zoom) / 2.0;
        self.update();
    }

    fn move_pointer(&mut self, dx: f32, dy: f32) -> bool {
        if self.keyboard
            || self.zoom <= 1.0
            || self.pointer_x.is_nan()
            || (dx == 0.0 && dy == 0.0)
            || !dx.is_finite()
            || !dy.is_finite()
        {
            return false;
        }
        self.position(
            (self.pointer_x + dx).clamp(0.0, 1.0),
            (self.pointer_y + dy).clamp(0.0, 1.0),
            false,
        );
        true
    }

    fn layout(&mut self, bounds: [f32; 6], ime: bool) {
        let [w, h, l, t, r, b] = bounds;
        if !bounds.iter().all(|value| value.is_finite()) || w <= 0.0 || h <= 0.0 || r <= l || b <= t
        {
            return;
        }
        if self.keyboard != ime {
            self.caret_x = f32::NAN;
            self.pointer_x = f32::NAN;
            self.center_caret = true;
        }
        if self.width != w || self.height != h || self.bottom != b {
            self.center_caret = true;
        }
        self.width = w;
        self.height = h;
        self.left = l;
        self.top = t;
        self.right = r;
        self.bottom = b;
        self.keyboard = ime;
        self.update();
    }

    fn pinch(&mut self, factor: f32, anchor_x: f32, anchor_y: f32) {
        if self.width <= 0.0
            || factor <= 0.0
            || !factor.is_finite()
            || !anchor_x.is_finite()
            || !anchor_y.is_finite()
        {
            return;
        }
        let next = (self.zoom * factor).clamp(1.0, 4.0);
        self.manual_x = anchor_x - (anchor_x - self.x) * next / self.scale;
        self.manual_y = anchor_y - (anchor_y - self.y) * next / self.scale;
        self.zoom = next;
        if self.zoom == 1.0 {
            self.manual_x = 0.0;
            self.manual_y = 0.0;
            self.pointer_x = f32::NAN;
        }
        self.update();
    }

    fn position(&mut self, nx: f32, ny: f32, caret: bool) {
        if caret != self.keyboard || self.width <= 0.0 {
            return;
        }
        if !(0.0..=1.0).contains(&nx) || !(0.0..=1.0).contains(&ny) {
            if caret {
                self.caret_x = f32::NAN;
                self.center_caret = true;
                self.update();
            } else {
                self.pointer_x = f32::NAN;
            }
            return;
        }
        if caret {
            if self.caret_x.is_nan() {
                self.center_caret = true;
            }
            self.caret_x = nx;
            self.caret_y = ny;
        } else {
            if self.zoom > 1.0
                && !self.pointer_x.is_nan()
                && (self.pointer_x != nx || self.pointer_y != ny)
            {
                self.manual_x = follow(
                    self.x,
                    nx * self.width * self.zoom,
                    self.left,
                    self.right,
                    false,
                );
                self.manual_y = follow(
                    self.y,
                    ny * self.height * self.zoom,
                    self.top,
                    self.bottom,
                    false,
                );
            }
            self.pointer_x = nx;
            self.pointer_y = ny;
        }
        self.update();
    }

    fn update(&mut self) {
        if self.width <= 0.0 {
            return;
        }
        if self.keyboard && !self.caret_x.is_finite() {
            // Keep the whole remote desktop visible until the host reports its caret.
            self.scale = 1.0_f32.min(
                ((self.right - self.left) / self.width).min((self.bottom - self.top) / self.height),
            );
            self.x = (self.left + self.right - self.width * self.scale) / 2.0;
            self.y = (self.top + self.bottom - self.height * self.scale) / 2.0;
        } else if self.keyboard {
            self.scale = 1.35_f32.max(self.zoom);
            let w = self.width * self.scale;
            let h = self.height * self.scale;
            self.x = bound(
                follow(
                    self.x,
                    self.caret_x * w,
                    self.left,
                    self.right,
                    self.center_caret,
                ),
                w,
                self.left,
                self.right,
            );
            self.y = bound(
                follow(
                    self.y,
                    self.caret_y * h,
                    self.top,
                    self.bottom,
                    self.center_caret,
                ),
                h,
                self.top,
                self.bottom,
            );
            self.center_caret = false;
        } else {
            self.scale = self.zoom;
            self.manual_x = bound(
                self.manual_x,
                self.width * self.scale,
                self.left,
                self.right,
            );
            self.manual_y = bound(
                self.manual_y,
                self.height * self.scale,
                self.top,
                self.bottom,
            );
            self.x = self.manual_x;
            self.y = self.manual_y;
        }
    }
}

fn follow(offset: f32, point: f32, start: f32, end: f32, center: bool) -> f32 {
    if center {
        return (start + end) / 2.0 - point;
    }
    let margin = (end - start) * 0.14;
    (start + margin - point).max((end - margin - point).min(offset))
}

fn bound(offset: f32, size: f32, start: f32, end: f32) -> f32 {
    if size <= end - start {
        return (start + end - size) / 2.0;
    }
    (end - size).max(start.min(offset))
}

#[no_mangle]
pub extern "C" fn pl_android_viewport_size() -> usize {
    mem::size_of::<Viewport>()
}

#[no_mangle]
pub extern "C" fn pl_android_viewport_approach(
    shown: f32,
    target: f32,
    elapsed_ms: f32,
    response_ms: f32,
) -> f32 {
    let remaining = target - shown;
    if remaining.abs() <= 0.4 {
        return target;
    }
    target - remaining * f64::from(-elapsed_ms / response_ms).exp() as f32
}

/// # Safety
/// memory is an exclusive, suitably aligned storage block of the given size. Operation zero
/// initializes it. Subsequent operations reuse that storage. A non-init call provides six floats.
#[no_mangle]
pub unsafe extern "C" fn pl_android_viewport_update(
    memory: *mut c_void,
    size: usize,
    operation: i32,
    values: *const [f32; 6],
    flag: bool,
) -> bool {
    let viewport = memory.cast::<Viewport>();
    if viewport.is_null() || !viewport.is_aligned() || size != mem::size_of::<Viewport>() {
        return false;
    }
    if operation == 0 {
        ptr::write(viewport, Viewport::default());
        return true;
    }
    let Some(values) = values.as_ref() else {
        return false;
    };
    let [a, b, c, _, _, _] = *values;
    let viewport = &mut *viewport;
    match operation {
        1 => viewport.layout(*values, flag),
        2 => viewport.pinch(a, b, c),
        3 => viewport.position(a, b, flag),
        4 => return viewport.move_pointer(a, b),
        5 => viewport.capture_changed(),
        _ => return false,
    }
    true
}

#[no_mangle]
pub extern "C" fn pl_android_pinch_classify(change: f32, travel: f64, slop: i32) -> i32 {
    let change = f64::from(change);
    let slop = f64::from(slop);
    if change.max(travel) < slop {
        0
    } else if change < slop || change < travel * 1.25 {
        1
    } else {
        2
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pointer_pan_and_frame_time() {
        let mut v = Viewport::default();
        v.layout([1000., 600., 0., 0., 1000., 600.], false);
        v.pinch(2., 500., 300.);
        assert!(!v.move_pointer(0.1, 0.));
        v.position(0.65, 0.5, false);
        let start = v.x;
        assert!(v.move_pointer(0.1, 0.));
        assert!(v.x < start);
        let first = pl_android_viewport_approach(start, v.x, 8., 24.);
        assert!(first < start && first > v.x);
        assert!(
            (pl_android_viewport_approach(start, v.x, 16., 24.)
                - pl_android_viewport_approach(first, v.x, 8., 24.))
            .abs()
                < 0.001
        );
        v.layout([1000., 600., 0., 0., 1000., 300.], true);
        assert!(!v.move_pointer(0.1, 0.));
    }

    #[test]
    fn caret_tracks_keyboard_and_restores_zoom() {
        let mut v = Viewport::default();
        v.layout([1200., 800., 0., 0., 1200., 800.], false);
        v.pinch(2., 300., 600.);
        let (x, y) = (v.x, v.y);
        v.layout([1200., 800., 0., 0., 1200., 400.], true);
        assert!(v.scale * 800. + v.y <= 400.);
        v.position(0.5, 0.92, true);
        assert!((0.0..=350.).contains(&(0.92 * 800. * v.scale + v.y)));
        v.position(0.5, 0.1, true);
        v.layout([1200., 800., 0., 0., 1200., 300.], true);
        assert!((0.0..300.).contains(&(0.1 * 800. * v.scale + v.y)));
        v.layout([1200., 800., 0., 0., 1200., 800.], false);
        assert_eq!((v.scale, v.x, v.y), (2., x, y));
    }

    #[test]
    fn pinch_anchors_then_follows_edges() {
        let mut v = Viewport::default();
        v.layout([1000., 600., 0., -100., 1000., 700.], false);
        v.pinch(2., 300., 200.);
        assert_eq!(300., 300. * v.scale + v.x);
        v.position(0.3, 0.4, false);
        v.position(0.97, 0.98, false);
        assert!(0.97 * 2000. + v.x <= 1000. && 0.98 * 1200. + v.y <= 700.);
        v.position(0.02, 0.02, false);
        assert!(0.02 * 2000. + v.x >= 0. && 0.02 * 1200. + v.y >= -100.);
        v.pinch(0.1, 300., 200.);
        assert_eq!((1., 0., 0.), (v.scale, v.x, v.y));
    }

    #[test]
    fn classifies_translation_and_scale_without_changing_thresholds() {
        assert_eq!(pl_android_pinch_classify(4., 6., 8), 0);
        assert_eq!(pl_android_pinch_classify(7., 60., 8), 1);
        assert_eq!(pl_android_pinch_classify(9., 8., 8), 1);
        assert_eq!(pl_android_pinch_classify(10., 8., 8), 2);
    }
}
