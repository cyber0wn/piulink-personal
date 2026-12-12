use std::{
    cell::RefCell,
    collections::BTreeMap,
    io,
    ptr::{null, null_mut},
    sync::{Arc, Mutex},
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::Gdi::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        HiDpi::GetDpiForWindow,
        Input::KeyboardAndMouse::{GetCapture, ReleaseCapture, SetCapture},
        WindowsAndMessaging::*,
    },
};

const WIDTH: i32 = 420;
const HEIGHT: i32 = 174;
const REFRESH: usize = 1;
const OVERLAY_OPACITY: u8 = 245;
const BG: u32 = color(21, 22, 25);
const PLATE: u32 = color(34, 36, 41);
const EDGE: u32 = color(52, 54, 60);
const TEXT: u32 = color(244, 244, 246);
const ACTIVE: u32 = color(242, 242, 245);

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct VirtualPadState {
    pub buttons: u16,
    pub left: u8,
    pub right: u8,
    pub axes: [i16; 4],
}

#[derive(Clone)]
pub struct VirtualPadInput(Arc<Mutex<Option<VirtualPadState>>>);

impl VirtualPadInput {
    pub fn snapshot(&self) -> Option<VirtualPadState> {
        self.0.lock().map(|snapshot| *snapshot).unwrap_or_default()
    }
}

pub struct VirtualPad {
    window: HWND,
    state: Box<RefCell<Overlay>>,
}

impl VirtualPad {
    pub fn create(owner: HWND, enabled: bool) -> io::Result<Self> {
        if owner.is_null() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Virtual gamepad requires its stream window",
            ));
        }
        let class_name = wide("PiuLinkVirtualGamepad");
        let title = wide("PiuLink 虚拟手柄");
        let window = unsafe {
            let instance = GetModuleHandleW(null());
            let class = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(window_proc),
                hInstance: instance,
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                lpszClassName: class_name.as_ptr(),
                ..Default::default()
            };
            let _ = RegisterClassW(&class);
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED,
                class_name.as_ptr(),
                title.as_ptr(),
                WS_POPUP,
                0,
                0,
                WIDTH,
                HEIGHT,
                owner,
                null_mut(),
                instance,
                null(),
            )
        };
        if window.is_null() {
            return Err(io::Error::last_os_error());
        }
        let state = Box::new(RefCell::new(Overlay {
            owner,
            enabled,
            visible: false,
            input: VirtualPadInput(Arc::new(Mutex::new(None))),
            contacts: BTreeMap::new(),
            canvas: Canvas {
                width: WIDTH,
                height: HEIGHT,
            },
        }));
        unsafe {
            SetWindowLongPtrW(
                window,
                GWLP_USERDATA,
                (&*state as *const RefCell<Overlay>) as isize,
            );
            SetLayeredWindowAttributes(window, 0, OVERLAY_OPACITY, LWA_ALPHA);
            if SetTimer(window, REFRESH, 80, None) == 0 {
                DestroyWindow(window);
                return Err(io::Error::last_os_error());
            }
            state.borrow_mut().position(window);
        }
        Ok(Self { window, state })
    }

    pub fn input(&self) -> VirtualPadInput {
        self.state.borrow().input.clone()
    }

    pub fn set_enabled(&self, enabled: bool) {
        let mut state = self.state.borrow_mut();
        state.enabled = enabled;
        unsafe {
            state.position(self.window);
        }
    }
}

impl Drop for VirtualPad {
    fn drop(&mut self) {
        unsafe {
            if IsWindow(self.window) != 0 {
                DestroyWindow(self.window);
            }
        }
    }
}

struct Overlay {
    owner: HWND,
    enabled: bool,
    visible: bool,
    input: VirtualPadInput,
    contacts: BTreeMap<u32, Contact>,
    canvas: Canvas,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Target {
    Button(u16),
    Trigger(bool),
    Stick(bool),
    Hide,
}

#[derive(Clone, Copy)]
struct Contact {
    control: Target,
    point: Point,
}

type Point = (i32, i32);

#[derive(Clone, Copy)]
struct Canvas {
    width: i32,
    height: i32,
}

impl Canvas {
    fn logical(self, point: POINT) -> Point {
        (
            point.x.saturating_mul(WIDTH) / self.width.max(1),
            point.y.saturating_mul(HEIGHT) / self.height.max(1),
        )
    }

    fn rect(self, area: Area) -> RECT {
        RECT {
            left: area.x * self.width / WIDTH,
            top: area.y * self.height / HEIGHT,
            right: (area.x + area.w) * self.width / WIDTH,
            bottom: (area.y + area.h) * self.height / HEIGHT,
        }
    }
}

#[derive(Clone, Copy)]
struct Area {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

impl Area {
    const fn rect(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }
    const fn circle(x: i32, y: i32, radius: i32) -> Self {
        Self::rect(x - radius, y - radius, radius * 2, radius * 2)
    }
    fn contains(self, (x, y): Point) -> bool {
        (self.x..self.x + self.w).contains(&x) && (self.y..self.y + self.h).contains(&y)
    }
}

struct Key {
    target: Target,
    name: &'static str,
    area: Area,
    circle: bool,
}

const L_STICK: Point = (122, 111);
const R_STICK: Point = (266, 111);
const STICK_RADIUS: i32 = 32;

const BUTTONS: &[Key] = &[
    key(
        "↑",
        Target::Button(0x0001),
        Area::rect(43, 69, 24, 24),
        false,
    ),
    key(
        "↓",
        Target::Button(0x0002),
        Area::rect(43, 121, 24, 24),
        false,
    ),
    key(
        "←",
        Target::Button(0x0004),
        Area::rect(17, 95, 24, 24),
        false,
    ),
    key(
        "→",
        Target::Button(0x0008),
        Area::rect(69, 95, 24, 24),
        false,
    ),
    key(
        "LB",
        Target::Button(0x0100),
        Area::rect(24, 26, 44, 25),
        false,
    ),
    key(
        "LT",
        Target::Trigger(false),
        Area::rect(74, 26, 44, 25),
        false,
    ),
    key(
        "RT",
        Target::Trigger(true),
        Area::rect(299, 26, 44, 25),
        false,
    ),
    key(
        "RB",
        Target::Button(0x0200),
        Area::rect(349, 26, 44, 25),
        false,
    ),
    key("−", Target::Button(0x0020), Area::circle(175, 85, 12), true),
    key("+", Target::Button(0x0010), Area::circle(211, 85, 12), true),
    key(
        "LS",
        Target::Button(0x0040),
        Area::circle(175, 132, 12),
        true,
    ),
    key(
        "RS",
        Target::Button(0x0080),
        Area::circle(211, 132, 12),
        true,
    ),
    key("Y", Target::Button(0x8000), Area::circle(351, 77, 15), true),
    key(
        "X",
        Target::Button(0x4000),
        Area::circle(319, 109, 15),
        true,
    ),
    key(
        "B",
        Target::Button(0x2000),
        Area::circle(383, 109, 15),
        true,
    ),
    key(
        "A",
        Target::Button(0x1000),
        Area::circle(351, 141, 15),
        true,
    ),
    key("×", Target::Hide, Area::rect(393, 5, 22, 20), false),
];

const fn key(name: &'static str, target: Target, area: Area, circle: bool) -> Key {
    Key {
        name,
        target,
        area,
        circle,
    }
}

impl Overlay {
    unsafe fn position(&mut self, window: HWND) {
        let foreground = GetForegroundWindow();
        let focused =
            foreground == self.owner || GetAncestor(foreground, GA_ROOTOWNER) == self.owner;
        let should_show = self.enabled
            && focused
            && IsWindowVisible(self.owner) != 0
            && IsIconic(self.owner) == 0;
        if !should_show {
            if self.visible {
                if GetCapture() == window {
                    ReleaseCapture();
                }
                ShowWindow(window, SW_HIDE);
            }
            self.visible = false;
            self.contacts.clear();
            self.publish();
            return;
        }
        let mut owner = RECT::default();
        GetClientRect(self.owner, &mut owner);
        let dpi = GetDpiForWindow(self.owner).max(96) as i32;
        let width = (WIDTH * dpi / 96)
            .min(owner.right.saturating_sub(16))
            .max(1);
        let height = (HEIGHT * width / WIDTH)
            .max(1)
            .min(owner.bottom.saturating_sub(16).max(1));
        let mut origin = POINT {
            x: (owner.right - width) / 2,
            y: (owner.bottom - height - 18 * dpi / 96).max(0),
        };
        ClientToScreen(self.owner, &mut origin);
        let mut current = RECT::default();
        GetWindowRect(window, &mut current);
        if !self.visible
            || (
                current.left,
                current.top,
                current.right - current.left,
                current.bottom - current.top,
            ) != (origin.x, origin.y, width, height)
        {
            let canvas = Canvas { width, height };
            if width != self.canvas.width || height != self.canvas.height || !self.visible {
                self.canvas = canvas;
                let curve = (18 * width / WIDTH).max(1);
                let region = CreateRoundRectRgn(0, 0, width + 1, height + 1, curve, curve);
                if !region.is_null() && SetWindowRgn(window, region, 1) == 0 {
                    DeleteObject(region);
                }
            }
            SetWindowPos(
                window,
                HWND_TOP,
                origin.x,
                origin.y,
                width,
                height,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
        self.visible = true;
        self.publish();
    }

    fn publish(&self) {
        let state = self.visible.then(|| report(self.contacts.values()));
        if let Ok(mut snapshot) = self.input.0.lock() {
            *snapshot = state;
        }
    }

    unsafe fn down(&mut self, window: HWND, id: u32, point: Point) {
        let Some(control) = hit(point) else {
            return;
        };
        if control == Target::Hide {
            self.enabled = false;
            self.position(window);
        } else {
            self.contacts.insert(id, Contact { control, point });
            if id == 0 {
                SetCapture(window);
            }
            self.changed(window);
        }
    }

    unsafe fn changed(&self, window: HWND) {
        self.publish();
        InvalidateRect(window, null(), 0);
    }

    unsafe fn paint(&self, window: HWND) {
        let mut paint = PAINTSTRUCT::default();
        let screen_dc = BeginPaint(window, &mut paint);
        if screen_dc.is_null() {
            return;
        }
        let w = self.canvas.width.max(1);
        let h = self.canvas.height.max(1);
        let mem_dc = CreateCompatibleDC(screen_dc);
        let mem_bmp = if !mem_dc.is_null() {
            CreateCompatibleBitmap(screen_dc, w, h)
        } else {
            null_mut()
        };
        let (dc, old_bmp) = if !mem_dc.is_null() && !mem_bmp.is_null() {
            (mem_dc, SelectObject(mem_dc, mem_bmp))
        } else {
            (screen_dc, null_mut())
        };
        let bg_brush = CreateSolidBrush(BG);
        FillRect(dc, &RECT { left: 0, top: 0, right: w, bottom: h }, bg_brush);
        DeleteObject(bg_brush);
        let key_font = font((15 * self.canvas.height / HEIGHT).max(9));
        let plate_font = font((12 * self.canvas.height / HEIGHT).max(8));
        let prior = SelectObject(dc, key_font);
        SetBkMode(dc, TRANSPARENT as i32);
        shape(
            dc,
            self.canvas.rect(Area::rect(0, 0, WIDTH, HEIGHT)),
            BG,
            EDGE,
            false,
        );
        SelectObject(dc, plate_font);
        label(
            dc,
            &mut self.canvas.rect(Area::rect(148, 14, 112, 26)),
            "虚拟手柄",
            TEXT,
        );
        SelectObject(dc, key_font);
        let sample = report(self.contacts.values());
        for key in BUTTONS {
            let active = match key.target {
                Target::Button(mask) => sample.buttons & mask != 0,
                Target::Trigger(false) => sample.left > 0,
                Target::Trigger(true) => sample.right > 0,
                _ => false,
            };
            let mut rect = self.canvas.rect(key.area);
            if key.target != Target::Hide {
                shape(
                    dc,
                    rect,
                    if active { ACTIVE } else { PLATE },
                    EDGE,
                    key.circle,
                );
            }
            label(dc, &mut rect, key.name, if active { color(20, 21, 23) } else { TEXT });
        }
        let axes = [
            [sample.axes[0], sample.axes[1]],
            [sample.axes[2], sample.axes[3]],
        ];
        for ((x, y), [ax, ay]) in [L_STICK, R_STICK].into_iter().zip(axes) {
            shape(
                dc,
                self.canvas.rect(Area::circle(x, y, STICK_RADIUS)),
                PLATE,
                EDGE,
                true,
            );
            let axis = |value: i16| i32::from(value) * 16 / 32767;
            shape(
                dc,
                self.canvas
                    .rect(Area::circle(x + axis(ax), y - axis(ay), 15)),
                if ax != 0 || ay != 0 { ACTIVE } else { EDGE },
                EDGE,
                true,
            );
        }
        SelectObject(dc, prior);
        DeleteObject(key_font);
        DeleteObject(plate_font);
        if dc == mem_dc {
            BitBlt(screen_dc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
            SelectObject(mem_dc, old_bmp);
            DeleteObject(mem_bmp);
        }
        if !mem_dc.is_null() {
            DeleteDC(mem_dc);
        }
        EndPaint(window, &paint);
    }
}

fn hit(point: Point) -> Option<Target> {
    if !Area::rect(0, 0, WIDTH, HEIGHT).contains(point) {
        return None;
    }
    if let Some(key) = BUTTONS.iter().find(|key| key.area.contains(point)) {
        return Some(key.target);
    }
    for (center, right) in [(L_STICK, false), (R_STICK, true)] {
        let (dx, dy) = (point.0 - center.0, point.1 - center.1);
        if dx * dx + dy * dy <= STICK_RADIUS * STICK_RADIUS {
            return Some(Target::Stick(right));
        }
    }
    None
}

fn report<'a>(contacts: impl Iterator<Item = &'a Contact>) -> VirtualPadState {
    let mut state = VirtualPadState::default();
    for contact in contacts {
        match contact.control {
            Target::Button(mask) => state.buttons |= mask,
            Target::Trigger(false) => state.left = 255,
            Target::Trigger(true) => state.right = 255,
            Target::Stick(right) => {
                let (x, y) = if right { R_STICK } else { L_STICK };
                let start = if right { 2 } else { 0 };
                let dx = f64::from(contact.point.0 - x);
                let dy = f64::from(y - contact.point.1);
                let extent = dx.hypot(dy);
                let scale = 32767.0 / extent.max(f64::from(STICK_RADIUS));
                state.axes[start] = (dx * scale).round() as i16;
                state.axes[start + 1] = (dy * scale).round() as i16;
            }
            Target::Hide => {}
        }
    }
    state
}

unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let state = GetWindowLongPtrW(window, GWLP_USERDATA) as *const RefCell<Overlay>;
    if let Some(state) = state.as_ref() {
        if let Ok(mut state) = state.try_borrow_mut() {
            match message {
                WM_TIMER if wparam == REFRESH => {
                    state.position(window);
                    return 0;
                }
                WM_MOUSEACTIVATE => return MA_NOACTIVATE as LRESULT,
                WM_ERASEBKGND => return 1,
                WM_PAINT => {
                    state.paint(window);
                    return 0;
                }
                WM_LBUTTONDOWN | WM_POINTERDOWN => {
                    let (id, point) = contact_point(window, message, wparam, lparam);
                    let point = state.canvas.logical(point);
                    if id != 0 || !synthetic_mouse() {
                        state.down(window, id, point);
                    }
                    return 0;
                }
                WM_MOUSEMOVE | WM_POINTERUPDATE => {
                    if message == WM_MOUSEMOVE && synthetic_mouse() {
                        return 0;
                    }
                    let (id, point) = contact_point(window, message, wparam, lparam);
                    let point = state.canvas.logical(point);
                    if let Some(contact) = state.contacts.get_mut(&id) {
                        if matches!(contact.control, Target::Stick(_)) {
                            contact.point = point;
                            state.changed(window);
                        }
                    }
                    return 0;
                }
                WM_LBUTTONUP | WM_POINTERUP | WM_CAPTURECHANGED | WM_POINTERCAPTURECHANGED => {
                    if message == WM_LBUTTONUP && synthetic_mouse() {
                        return 0;
                    }
                    let id = if matches!(message, WM_POINTERUP | WM_POINTERCAPTURECHANGED) {
                        (wparam & 0xffff) as u32
                    } else {
                        0
                    };
                    if state.contacts.remove(&id).is_some() {
                        state.changed(window);
                    }
                    if id == 0 && GetCapture() == window {
                        ReleaseCapture();
                    }
                    return 0;
                }
                WM_CLOSE => {
                    state.enabled = false;
                    state.position(window);
                    return 0;
                }
                WM_NCDESTROY => {
                    KillTimer(window, REFRESH);
                    SetWindowLongPtrW(window, GWLP_USERDATA, 0);
                    state.contacts.clear();
                    state.visible = false;
                    state.publish();
                }
                _ => {}
            }
        }
    }
    DefWindowProcW(window, message, wparam, lparam)
}

unsafe fn contact_point(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> (u32, POINT) {
    let mut point = POINT {
        x: (lparam as i16).into(),
        y: ((lparam >> 16) as i16).into(),
    };
    if matches!(message, WM_POINTERDOWN | WM_POINTERUPDATE) {
        ScreenToClient(window, &mut point);
        ((wparam & 0xffff) as u32, point)
    } else {
        (0, point)
    }
}

fn synthetic_mouse() -> bool {
    unsafe { (GetMessageExtraInfo() as u32 & 0xffffff00) == 0xff515700 }
}

unsafe fn font(height: i32) -> HFONT {
    let name = wide("Microsoft YaHei UI");
    CreateFontW(
        -height,
        0,
        0,
        0,
        FW_SEMIBOLD as i32,
        0,
        0,
        0,
        DEFAULT_CHARSET as u32,
        OUT_DEFAULT_PRECIS as u32,
        CLIP_DEFAULT_PRECIS as u32,
        CLEARTYPE_QUALITY as u32,
        DEFAULT_PITCH as u32,
        name.as_ptr(),
    )
}

unsafe fn label(dc: HDC, area: &mut RECT, text: &str, ink: u32) {
    SetTextColor(dc, ink);
    let value = wide(text);
    DrawTextW(
        dc,
        value.as_ptr(),
        -1,
        area,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
}

unsafe fn shape(dc: HDC, area: RECT, background: u32, border: u32, circle: bool) {
    let radius = if circle {
        (area.bottom - area.top).max(2)
    } else {
        (11 * (area.bottom - area.top) / 24).max(6)
    };
    crate::chrome::rounded(dc, area, radius, background, Some(border));
}

const fn color(red: u8, green: u8, blue: u8) -> u32 {
    red as u32 | (green as u32) << 8 | (blue as u32) << 16
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain([0]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thumbsticks_and_buttons_can_be_held_by_independent_contacts() {
        let axis = (L_STICK.0 + STICK_RADIUS, L_STICK.1);
        let pressed = [
            Contact {
                control: Target::Stick(false),
                point: axis,
            },
            Contact {
                control: Target::Button(0x1000),
                point: (351, 141),
            },
            Contact {
                control: Target::Trigger(true),
                point: (314, 40),
            },
        ];
        let state = report(pressed.iter());
        assert_eq!(state.axes, [32767, 0, 0, 0]);
        assert_eq!((state.buttons, state.left, state.right), (0x1000, 0, 255));
        assert_eq!(report(core::iter::empty()), VirtualPadState::default());
    }
}
