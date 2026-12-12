use crate::{
    pointer_geometry::Viewport,
    pointer_packet::{self, Contact, Event, Packet, Tool},
};
use std::{
    sync::OnceLock,
    time::{Duration, Instant},
};
use windows::{
    core::{s, w, Error, BOOL},
    Win32::{
        Foundation::{POINT, RECT},
        System::LibraryLoader::{GetModuleHandleW, GetProcAddress},
        UI::{
            Controls::{
                HSYNTHETICPOINTERDEVICE, POINTER_FEEDBACK_DEFAULT, POINTER_FEEDBACK_MODE,
                POINTER_TYPE_INFO, POINTER_TYPE_INFO_0,
            },
            Input::Pointer::{POINTER_FLAGS, POINTER_INFO, POINTER_PEN_INFO, POINTER_TOUCH_INFO},
            WindowsAndMessaging::*,
        },
    },
};

const CONTACTS: usize = 10;
const REPEAT: Duration = Duration::from_millis(50);

type Create = unsafe extern "system" fn(
    POINTER_INPUT_TYPE,
    u32,
    POINTER_FEEDBACK_MODE,
) -> HSYNTHETICPOINTERDEVICE;
type Inject =
    unsafe extern "system" fn(HSYNTHETICPOINTERDEVICE, *const POINTER_TYPE_INFO, u32) -> BOOL;
type Destroy = unsafe extern "system" fn(HSYNTHETICPOINTERDEVICE);

struct Api {
    create: Create,
    inject: Inject,
    destroy: Destroy,
}

fn api() -> Option<&'static Api> {
    #[cfg(test)]
    if let Some(api) = TEST_API.get() {
        return Some(api);
    }
    static API: OnceLock<Option<Api>> = OnceLock::new();
    API.get_or_init(|| unsafe {
        let user32 = GetModuleHandleW(w!("user32.dll")).ok()?;
        Some(Api {
            create: std::mem::transmute::<_, Create>(GetProcAddress(
                user32,
                s!("CreateSyntheticPointerDevice"),
            )?),
            inject: std::mem::transmute::<_, Inject>(GetProcAddress(
                user32,
                s!("InjectSyntheticPointerInput"),
            )?),
            destroy: std::mem::transmute::<_, Destroy>(GetProcAddress(
                user32,
                s!("DestroySyntheticPointerDevice"),
            )?),
        })
    })
    .as_ref()
}

pub fn available() -> bool {
    api().is_some()
}

struct Device {
    handle: HSYNTHETICPOINTERDEVICE,
    api: &'static Api,
}

impl Device {
    fn send(
        slot: &mut Option<Self>,
        kind: POINTER_INPUT_TYPE,
        limit: u32,
        data: &[POINTER_TYPE_INFO],
    ) -> bool {
        let Some(api) = api() else { return false };
        let device = slot.get_or_insert_with(|| Self {
            handle: unsafe { (api.create)(kind, limit, POINTER_FEEDBACK_DEFAULT) },
            api,
        });
        if device.handle.is_invalid() {
            eprintln!(
                "Creating synthetic Windows pointer device: {}",
                Error::from_thread()
            );
        } else if unsafe { (api.inject)(device.handle, data.as_ptr(), data.len() as u32) }.as_bool()
        {
            return true;
        } else {
            eprintln!(
                "Injecting synthetic Windows pointer frame: {}",
                Error::from_thread()
            );
        }
        // The OS may already have canceled a device's contacts on a display
        // change. A new interaction starts from a fresh device after failure.
        *slot = None;
        false
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        if !self.handle.is_invalid() {
            unsafe { (self.api.destroy)(self.handle) };
        }
    }
}

fn pointer(kind: POINTER_INPUT_TYPE, id: u32, state: Contact) -> POINTER_INFO {
    POINTER_INFO {
        pointerType: kind,
        pointerId: id,
        pointerFlags: POINTER_FLAGS(state.flags),
        ptPixelLocation: POINT {
            x: state.point[0],
            y: state.point[1],
        },
        ..Default::default()
    }
}

#[derive(Default)]
struct Touch {
    id: u32,
    state: Contact,
    area: Option<RECT>,
    rotation: Option<u16>,
    pressure: Option<u32>,
}

impl Touch {
    fn data(&self) -> POINTER_TYPE_INFO {
        let mut mask = 0;
        if self.area.is_some() {
            mask |= TOUCH_MASK_CONTACTAREA;
        }
        if self.rotation.is_some() {
            mask |= TOUCH_MASK_ORIENTATION;
        }
        if self.pressure.is_some() {
            mask |= TOUCH_MASK_PRESSURE;
        }
        POINTER_TYPE_INFO {
            r#type: PT_TOUCH,
            Anonymous: POINTER_TYPE_INFO_0 {
                touchInfo: POINTER_TOUCH_INFO {
                    pointerInfo: pointer(PT_TOUCH, self.id, self.state),
                    touchMask: mask,
                    rcContact: self.area.unwrap_or_default(),
                    orientation: u32::from(self.rotation.unwrap_or_default()),
                    pressure: self.pressure.unwrap_or(if self.state.in_contact() {
                        512
                    } else {
                        0
                    }),
                    ..Default::default()
                },
            },
        }
    }
}

#[derive(Default)]
struct Pen {
    state: Contact,
    eraser: bool,
    barrel: bool,
    pressure: Option<u32>,
    rotation: Option<u16>,
    tilt: Option<[i32; 2]>,
}

impl Pen {
    fn data(&self) -> POINTER_TYPE_INFO {
        let mut mask = 0;
        if self.rotation.is_some() {
            mask |= PEN_MASK_ROTATION;
        }
        if self.tilt.is_some() {
            mask |= PEN_MASK_TILT_X | PEN_MASK_TILT_Y;
        }
        if self.pressure.is_some() {
            mask |= PEN_MASK_PRESSURE;
        }
        let [tilt_x, tilt_y] = self.tilt.unwrap_or_default();
        POINTER_TYPE_INFO {
            r#type: PT_PEN,
            Anonymous: POINTER_TYPE_INFO_0 {
                penInfo: POINTER_PEN_INFO {
                    pointerInfo: pointer(PT_PEN, 0, self.state),
                    penFlags: (u32::from(self.barrel) * PEN_FLAG_BARREL)
                        | (u32::from(self.eraser) * PEN_FLAG_ERASER),
                    penMask: mask,
                    pressure: self.pressure.unwrap_or_default(),
                    rotation: u32::from(self.rotation.unwrap_or_default()),
                    tiltX: tilt_x,
                    tiltY: tilt_y,
                },
            },
        }
    }
}

#[derive(Default)]
pub struct Pointers {
    touch_device: Option<Device>,
    pen_device: Option<Device>,
    touches: Vec<Touch>,
    pen: Pen,
    touch_due: Option<Instant>,
    pen_due: Option<Instant>,
}

impl Pointers {
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn update(&mut self, packet: Packet, viewport: Option<Viewport>) {
        self.update_screen(packet, viewport.map(|v| (v, [0, 0])));
    }

    pub fn update_screen(&mut self, packet: Packet, viewport: Option<(Viewport, [i32; 2])>) {
        let point = if packet.event.has_position() {
            let Some(point) = viewport.and_then(|(v, origin)| v.screen_pixel(origin, packet.point)) else {
                self.cancel();
                return;
            };
            point
        } else {
            [0; 2]
        };
        match packet.tool {
            Tool::Touch { id, area } => {
                if packet.event == Event::CancelAll {
                    self.cancel_touches();
                    return;
                }
                let index =
                    if let Some(index) = self.touches.iter().position(|touch| touch.id == id) {
                        index
                    } else if matches!(packet.event, Event::Hover | Event::Down) {
                        if self.touches.len() == CONTACTS {
                            self.cancel_touches();
                        }
                        self.touches.push(Touch {
                            id,
                            ..Default::default()
                        });
                        self.touches.len() - 1
                    } else {
                        return;
                    };
                let touch = &mut self.touches[index];
                if touch.state.apply(packet.event, point) {
                    touch.rotation = packet.rotation;
                    touch.pressure = (touch.state.in_contact() && packet.pressure != 0.0)
                        .then(|| (packet.pressure * 1024.0) as u32);
                    touch.area = viewport
                        .filter(|_| touch.state.in_contact() && area[0] > 0.0)
                        .map(|(view, origin)| contact_rect(view, origin, touch.state.point, area, packet.rotation));
                    self.send_touches();
                }
            }
            Tool::Pen {
                tool,
                buttons,
                tilt,
            } => {
                if !self.pen.state.apply(packet.event, point) {
                    return;
                }
                self.pen.barrel = buttons != 0;
                if tool != 0 {
                    self.pen.eraser = tool == 2;
                }
                if packet.event != Event::Buttons {
                    self.pen.rotation = packet.rotation;
                    self.pen.tilt = tilt
                        .zip(packet.rotation)
                        .map(|(tilt, rotation)| pointer_packet::pen_tilt(tilt, rotation));
                    self.pen.pressure = (self.pen.state.in_contact() && packet.pressure != 0.0)
                        .then(|| (packet.pressure * 1024.0) as u32);
                }
                self.send_pen();
            }
        }
    }

    fn send_touches(&mut self) {
        let mut records = [POINTER_TYPE_INFO::default(); CONTACTS];
        for (out, touch) in records.iter_mut().zip(&self.touches) {
            *out = touch.data();
        }
        if !Device::send(
            &mut self.touch_device,
            PT_TOUCH,
            CONTACTS as u32,
            &records[..self.touches.len()],
        ) {
            self.touches.clear();
        }
        self.touches.retain_mut(|touch| {
            touch.state.refresh();
            touch.state.active()
        });
        self.touch_due = (!self.touches.is_empty()).then(|| Instant::now() + REPEAT);
    }

    fn send_pen(&mut self) {
        if !Device::send(&mut self.pen_device, PT_PEN, 1, &[self.pen.data()]) {
            self.pen = Pen::default();
        }
        self.pen.state.refresh();
        self.pen_due = self.pen.state.active().then(|| Instant::now() + REPEAT);
    }

    fn cancel_touches(&mut self) {
        if self.touches.is_empty() {
            return;
        }
        for touch in &mut self.touches {
            touch.state.apply(Event::CancelAll, [0; 2]);
            touch.area = None;
            touch.pressure = None;
            touch.rotation = None;
        }
        self.send_touches();
    }

    pub fn cancel(&mut self) {
        self.cancel_touches();
        if self.pen.state.apply(Event::CancelAll, [0; 2]) {
            self.pen.pressure = None;
            self.send_pen();
        }
    }

    pub fn poll(&mut self, viewport_available: impl FnOnce() -> bool) {
        let now = Instant::now();
        let touch_due = self.touch_due.is_some_and(|due| due <= now);
        let pen_due = self.pen_due.is_some_and(|due| due <= now);
        if (touch_due || pen_due) && !viewport_available() {
            self.cancel();
            return;
        }
        if touch_due {
            self.send_touches();
        }
        if pen_due {
            self.send_pen();
        }
    }
}

impl Drop for Pointers {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn contact_rect(
    view: Viewport,
    virtual_origin: [i32; 2],
    point: [i32; 2],
    area: [f32; 2],
    rotation: Option<u16>,
) -> RECT {
    let [width, height] = pointer_packet::touch_size(area, rotation, view.display);
    let [x, y] = point;
    let left = virtual_origin[0].saturating_add(view.origin[0]);
    let top = virtual_origin[1].saturating_add(view.origin[1]);
    RECT {
        left: left.max(x - (width / 2.0).floor() as i32),
        right: left.saturating_add(view.display[0]).min(x + (width / 2.0).ceil() as i32),
        top: top.max(y - (height / 2.0).floor() as i32),
        bottom: top.saturating_add(view.display[1]).min(y + (height / 2.0).ceil() as i32),
    }
}

#[cfg(test)]
thread_local! {
    static TEST_API: std::cell::Cell<Option<&'static Api>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use windows::Win32::UI::Input::Pointer::{
        POINTER_FLAG_CANCELED, POINTER_FLAG_DOWN, POINTER_FLAG_UP,
    };

    thread_local! {
        static FRAMES: RefCell<Vec<Vec<POINTER_TYPE_INFO>>> = const { RefCell::new(Vec::new()) };
        static FAIL_CREATE: Cell<bool> = const { Cell::new(false) };
        static FAIL: Cell<bool> = const { Cell::new(false) };
        static DESTROYED: Cell<usize> = const { Cell::new(0) };
    }

    unsafe extern "system" fn create(
        _: POINTER_INPUT_TYPE,
        _: u32,
        _: POINTER_FEEDBACK_MODE,
    ) -> HSYNTHETICPOINTERDEVICE {
        if FAIL_CREATE.replace(false) {
            return HSYNTHETICPOINTERDEVICE::default();
        }
        HSYNTHETICPOINTERDEVICE(std::ptr::dangling_mut::<u8>().cast())
    }

    unsafe extern "system" fn inject(
        _: HSYNTHETICPOINTERDEVICE,
        frames: *const POINTER_TYPE_INFO,
        count: u32,
    ) -> BOOL {
        let frames = unsafe { std::slice::from_raw_parts(frames, count as usize) };
        FRAMES.with_borrow_mut(|seen| seen.push(frames.to_vec()));
        BOOL(i32::from(!FAIL.replace(false)))
    }

    unsafe extern "system" fn destroy(_: HSYNTHETICPOINTERDEVICE) {
        DESTROYED.set(DESTROYED.get() + 1);
    }

    const VIEW: Viewport = Viewport {
        origin: [0, 80],
        display: [1600, 900],
        desktop: [3800, 1400],
        video: [1600, 1200],
    };

    fn touch(id: u32, event: Event, point: [f32; 2]) -> Packet {
        Packet {
            event,
            tool: Tool::Touch {
                id,
                area: [0.04, 0.023],
            },
            point,
            pressure: 0.75,
            rotation: Some(270),
        }
    }

    fn with_test_api(test: impl FnOnce()) {
        static RECORDER: Api = Api {
            create,
            inject,
            destroy,
        };
        TEST_API.set(Some(&RECORDER));
        FRAMES.with_borrow_mut(Vec::clear);
        DESTROYED.set(0);
        struct Restore;
        impl Drop for Restore {
            fn drop(&mut self) {
                TEST_API.set(None);
            }
        }
        let _restore = Restore;
        FAIL_CREATE.set(false);
        FAIL.set(false);
        test();
    }

    #[test]
    fn failed_devices_leave_no_repeat_or_contact_on_touch_or_pen() {
        let touch = touch(42, Event::Down, [0.25, 0.5]);
        let pen = Packet { tool: Tool::Pen { tool: 1, buttons: 0, tilt: None }, ..touch };
        for packet in [touch, pen] {
            with_test_api(|| {
                let mut pointers = Pointers::default();
                FAIL_CREATE.set(true);
                pointers.update(packet, Some(VIEW));
                assert!(FRAMES.with_borrow(Vec::is_empty));
                assert_eq!(DESTROYED.get(), 0);
                assert!(pointers.touch_due.is_none() && pointers.pen_due.is_none());
                pointers.poll(|| panic!("Creation failure left a repeat"));

                pointers.update(packet, Some(VIEW));
                FAIL.set(true);
                pointers.cancel();
                assert_eq!(FRAMES.with_borrow(Vec::len), 2);
                assert_eq!(DESTROYED.get(), 1);
                assert!(pointers.touch_due.is_none() && pointers.pen_due.is_none());
                pointers.update(Packet { event: Event::Move, ..packet }, Some(VIEW));
                assert_eq!(FRAMES.with_borrow(Vec::len), 2);
                pointers.update(packet, Some(VIEW));
                assert_eq!(FRAMES.with_borrow(Vec::len), 3);
            });
        }
    }

    #[test]
    fn disappearing_viewport_cancels_held_touch_and_pen_once() {
        for loss_on_refresh in [false, true] {
            with_test_api(|| {
                let mut pointers = Pointers::default();
                let down = touch(5, Event::Down, [0.25, 0.5]);
                pointers.update(down, Some(VIEW));
                pointers.update(Packet { tool: Tool::Pen { tool: 1, buttons: 0, tilt: None }, ..down }, Some(VIEW));
                if loss_on_refresh {
                    pointers.touch_due = Some(Instant::now());
                    pointers.poll(|| false);
                } else {
                    pointers.update(Packet { event: Event::Move, ..down }, None);
                }
                assert!(pointers.touch_due.is_none() && pointers.pen_due.is_none());
                pointers.poll(|| panic!("No active pointers to refresh"));
                pointers.cancel();
                FRAMES.with_borrow(|frames| {
                    assert_eq!(frames.len(), 4);
                    let touch = unsafe { frames[2][0].Anonymous.touchInfo };
                    let pen = unsafe { frames[3][0].Anonymous.penInfo };
                    assert_eq!(touch.pointerInfo.pointerFlags, POINTER_FLAG_UP | POINTER_FLAG_CANCELED);
                    assert_eq!(pen.pointerInfo.pointerFlags, POINTER_FLAG_UP | POINTER_FLAG_CANCELED);
                    assert_eq!(touch.pointerInfo.ptPixelLocation, pen.pointerInfo.ptPixelLocation);
                    assert_eq!(touch.pointerInfo.ptPixelLocation, POINT { x: 400, y: 530 });
                });
                pointers.update(down, Some(VIEW));
                assert_eq!(pointers.touches.len(), 1);
            });
        }
    }

    #[test]
    fn touch_overflow_and_delivery_failure_release_state_before_reuse() {
        with_test_api(replay_overflow_and_failure);
    }

    fn replay_overflow_and_failure() {
        let mut pointers = Pointers::default();
        let point = [0.25, 0.5];
        pointers.update(touch(1, Event::Move, point), Some(VIEW));
        assert!(FRAMES.with_borrow(Vec::is_empty));
        for id in 1..=11 {
            pointers.update(touch(id, Event::Down, point), Some(VIEW));
        }
        FRAMES.with_borrow(|seen| {
            assert_eq!(seen.len(), 12);
            assert_eq!(seen[10].len(), 10);
            for pointer in &seen[10] {
                let touch = unsafe { pointer.Anonymous.touchInfo };
                assert_eq!(
                    touch.pointerInfo.pointerFlags,
                    POINTER_FLAG_UP | POINTER_FLAG_CANCELED
                );
                assert_eq!(touch.touchMask, TOUCH_MASK_NONE);
            }
            let fresh = unsafe { seen[11][0].Anonymous.touchInfo };
            assert_eq!(fresh.pointerInfo.pointerId, 11);
            assert_eq!(
                fresh.pointerInfo.pointerFlags.0 & POINTER_FLAG_DOWN.0,
                POINTER_FLAG_DOWN.0
            );
            assert_eq!(fresh.pointerInfo.ptPixelLocation, POINT { x: 400, y: 530 });
            assert_eq!(fresh.pressure, 768);
            assert!(fresh.rcContact.left < 400 && fresh.rcContact.right > 400);
            assert!(fresh.rcContact.top < 530 && fresh.rcContact.bottom > 530);
        });
        FAIL.set(true);
        pointers.update(touch(11, Event::Move, [0.5, 0.5]), Some(VIEW));
        assert!(pointers.touches.is_empty());
        assert!(pointers.touch_due.is_none());
        assert_eq!(DESTROYED.get(), 1);
        pointers.update(touch(21, Event::Down, point), Some(VIEW));
        pointers.touch_due = Some(Instant::now());
        pointers.poll(|| true);
        pointers.update(touch(21, Event::Up, [0.0, 0.0]), None);
        FRAMES.with_borrow(|seen| {
            let repeat = unsafe { seen[seen.len() - 2][0].Anonymous.touchInfo };
            let up = unsafe { seen.last().unwrap()[0].Anonymous.touchInfo };
            assert_eq!(
                repeat.pointerInfo.pointerFlags.0,
                pointer_packet::IN_RANGE | pointer_packet::IN_CONTACT | pointer_packet::UPDATE
            );
            assert_eq!(up.pointerInfo.pointerFlags, POINTER_FLAG_UP);
            assert_eq!(
                up.pointerInfo.ptPixelLocation,
                repeat.pointerInfo.ptPixelLocation
            );
        });
        assert!(pointers.touches.is_empty());
        drop(pointers);
        assert_eq!(DESTROYED.get(), 2);
    }

    #[test]
    fn negative_virtual_desktop_origin_keeps_touch_pixel_and_contact_rect_on_left_monitor() {
        with_test_api(|| {
            let mut pointers = Pointers::default();
            let left_view = Viewport {
                origin: [0, 0],
                display: [1920, 1080],
                desktop: [3840, 1080],
                video: [1920, 1080],
            };
            pointers.update_screen(touch(7, Event::Down, [0.5, 0.5]), Some((left_view, [-1920, 0])));
            FRAMES.with_borrow(|seen| {
                assert_eq!(seen.len(), 1);
                let info = unsafe { seen[0][0].Anonymous.touchInfo };
                assert_eq!(info.pointerInfo.ptPixelLocation, POINT { x: -960, y: 540 });
                assert!(info.rcContact.left >= -1920 && info.rcContact.left < -960);
                assert!(info.rcContact.right > -960 && info.rcContact.right <= 0);
            });
        });
    }
}
