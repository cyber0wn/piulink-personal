use crate::gamepad::Feedback;
use crate::gamepad_report::{Event, State};
use anyhow::{anyhow, Result};
use std::{ffi::c_void, os::windows::ffi::OsStrExt, ptr::NonNull, sync::OnceLock};
use windows_sys::Win32::{
    Foundation::FreeLibrary,
    System::LibraryLoader::{
        GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
        LOAD_LIBRARY_SEARCH_SYSTEM32,
    },
};

struct Extended {
    touch: unsafe extern "C" fn(*mut c_void, u8, u32, f32, f32) -> i32,
    motion: unsafe extern "C" fn(*mut c_void, u8, f32, f32, f32) -> i32,
    battery: unsafe extern "C" fn(*mut c_void, u8, u8) -> i32,
    triggers: unsafe extern "C" fn(*mut c_void, *mut u8) -> i32,
}

struct Api {
    extended: Option<Extended>,
    probe: unsafe extern "C" fn() -> u32,
    open: unsafe extern "C" fn(u32, u32) -> *mut c_void,
    alive: unsafe extern "C" fn(*mut c_void) -> i32,
    update: unsafe extern "C" fn(*mut c_void, u32, u8, u8, i16, i16, i16, i16) -> i32,
    feedback: unsafe extern "C" fn(*mut c_void, *mut u8) -> i32,
    close: unsafe extern "C" fn(*mut c_void),
}

fn api() -> Option<&'static Api> {
    static API: OnceLock<Option<Api>> = OnceLock::new();
    API.get_or_init(|| {
        let dll = std::env::current_exe()
            .ok()?
            .with_file_name("piulink_usb_devices.dll");
        let path: Vec<_> = dll.as_os_str().encode_wide().chain(Some(0)).collect();
        unsafe {
            let module = LoadLibraryExW(
                path.as_ptr(),
                std::ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
            );
            if module.is_null() {
                return None;
            }
            macro_rules! symbol {
                ($name:literal) => {
                    std::mem::transmute(GetProcAddress(module, concat!($name, "\0").as_ptr())?)
                };
            }
            let loaded = (|| {
                Some(Api {
                    extended: (|| {
                        Some(Extended {
                            touch: symbol!("piulink_usb_pad_touch"),
                            motion: symbol!("piulink_usb_pad_motion"),
                            battery: symbol!("piulink_usb_pad_battery"),
                            triggers: symbol!("piulink_usb_pad_triggers"),
                        })
                    })(),
                    probe: symbol!("piulink_usb_probe"),
                    open: symbol!("piulink_usb_open"),
                    alive: symbol!("piulink_usb_alive"),
                    update: symbol!("piulink_usb_pad"),
                    feedback: symbol!("piulink_usb_feedback"),
                    close: symbol!("piulink_usb_close"),
                })
            })();
            if loaded.is_none() {
                FreeLibrary(module);
            }
            // Successful modules live as long as their function pointers.
            loaded
        }
    })
    .as_ref()
}

pub fn available() -> bool {
    api().is_some_and(|api| (unsafe { (api.probe)() } & 2) != 0)
}

pub fn supports_extended_input() -> bool {
    api().is_some_and(|api| api.extended.is_some() && (unsafe { (api.probe)() } & 2) != 0)
}

pub struct DualSense {
    api: &'static Api,
    handle: NonNull<c_void>,
}

impl DualSense {
    pub fn open(slot: usize) -> Result<Self> {
        let api = api().ok_or_else(|| anyhow!("USB/IP gamepad helper unavailable"))?;
        let handle = NonNull::new(unsafe { (api.open)(2, slot as u32) })
            .ok_or_else(|| anyhow!("Could not attach the USB/IP DualSense"))?;
        Ok(Self { api, handle })
    }
    pub fn alive(&self) -> bool {
        unsafe { (self.api.alive)(self.handle.as_ptr()) == 1 }
    }
    pub fn update(&self, state: State) -> bool {
        let [lx, ly, rx, ry] = state.sticks;
        let [lt, rt] = state.triggers;
        unsafe {
            (self.api.update)(self.handle.as_ptr(), state.buttons, lt, rt, lx, ly, rx, ry) == 1
        }
    }
    pub fn extended(&self) -> bool {
        self.api.extended.is_some()
    }

    pub fn send_event(&self, event: Event, capabilities: u16) -> bool {
        let Some(api) = &self.api.extended else {
            return true;
        };
        let raw = self.handle.as_ptr();
        unsafe {
            match event {
                Event::Touch {
                    kind,
                    id,
                    xy: [x, y],
                } if capabilities & 8 != 0 => (api.touch)(raw, kind, id, x, y) == 1,
                Event::Motion {
                    kind,
                    axes: [x, y, z],
                } if (kind == 1 && capabilities & 0x10 != 0)
                    || (kind == 2 && capabilities & 0x20 != 0) =>
                {
                    (api.motion)(raw, kind, x, y, z) == 1
                }
                Event::Battery { kind, percentage } if capabilities & 0x40 != 0 => {
                    (api.battery)(raw, kind, percentage) == 1
                }
                _ => true,
            }
        }
    }

    pub fn adaptive_triggers(&self, index: u16) -> Option<Feedback> {
        let api = self.api.extended.as_ref()?;
        let mut raw = [0u8; 23];
        if unsafe { (api.triggers)(self.handle.as_ptr(), raw.as_mut_ptr()) } != 1
            || raw[0] & 0x0c == 0
        {
            return None;
        }
        Some(Feedback::AdaptiveTriggers {
            index,
            event_flags: raw[0] & 0x0c,
            type_left: raw[1],
            left: raw[2..12].try_into().unwrap(),
            type_right: raw[12],
            right: raw[13..23].try_into().unwrap(),
        })
    }

    pub fn feedback(&self) -> Option<([u8; 2], Option<[u8; 3]>)> {
        let mut data = [0; 5];
        if unsafe { (self.api.feedback)(self.handle.as_ptr(), data.as_mut_ptr()) } == 1 {
            let [weak, strong, red, green, blue] = data;
            Some(([strong, weak], Some([red, green, blue])))
        } else {
            None
        }
    }
}
impl Drop for DualSense {
    fn drop(&mut self) {
        unsafe {
            (self.api.close)(self.handle.as_ptr());
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[derive(Default)]
    struct Fixture {
        last: Option<State>,
        closed: bool,
        feedback_pending: bool,
        trigger_pending: bool,
        touched: Option<(u8, u32, f32, f32)>,
        moved: Option<(u8, f32, f32, f32)>,
        charge: Option<(u8, u8)>,
    }

    unsafe extern "C" fn probe() -> u32 {
        2
    }
    unsafe extern "C" fn open(_: u32, _: u32) -> *mut c_void {
        std::ptr::null_mut()
    }
    unsafe extern "C" fn alive(_: *mut c_void) -> i32 {
        1
    }
    unsafe extern "C" fn update(
        handle: *mut c_void,
        buttons: u32,
        lt: u8,
        rt: u8,
        lx: i16,
        ly: i16,
        rx: i16,
        ry: i16,
    ) -> i32 {
        (*handle.cast::<Fixture>()).last = Some(State {
            buttons,
            triggers: [lt, rt],
            sticks: [lx, ly, rx, ry],
        });
        1
    }
    unsafe extern "C" fn feedback(handle: *mut c_void, output: *mut u8) -> i32 {
        if !std::mem::take(&mut (*handle.cast::<Fixture>()).feedback_pending) {
            return 0;
        }
        output.copy_from_nonoverlapping([11_u8, 22, 33, 44, 55].as_ptr(), 5);
        1
    }
    unsafe extern "C" fn close(handle: *mut c_void) {
        (*handle.cast::<Fixture>()).closed = true;
    }
    unsafe extern "C" fn touch(p: *mut c_void, kind: u8, id: u32, x: f32, y: f32) -> i32 {
        (*p.cast::<Fixture>()).touched = Some((kind, id, x, y));
        1
    }
    unsafe extern "C" fn motion(p: *mut c_void, kind: u8, x: f32, y: f32, z: f32) -> i32 {
        (*p.cast::<Fixture>()).moved = Some((kind, x, y, z));
        1
    }
    unsafe extern "C" fn battery(p: *mut c_void, kind: u8, percentage: u8) -> i32 {
        (*p.cast::<Fixture>()).charge = Some((kind, percentage));
        1
    }
    unsafe extern "C" fn triggers(p: *mut c_void, out: *mut u8) -> i32 {
        if !std::mem::take(&mut (*p.cast::<Fixture>()).trigger_pending) {
            return 0;
        }
        let mut raw = [0u8; 23];
        raw[0] = 12;
        for (index, b) in raw[1..].iter_mut().enumerate() {
            *b = 0xa0 + index as u8;
        }
        out.copy_from_nonoverlapping(raw.as_ptr(), raw.len());
        1
    }

    pub(crate) fn extended_roundtrip(run: impl FnOnce(DualSense), enabled: bool) {
        static EXTENDED_API: Api = Api {
            extended: Some(Extended {
                touch,
                motion,
                battery,
                triggers,
            }),
            probe,
            open,
            alive,
            update,
            feedback,
            close,
        };
        let mut fixture = Fixture {
            trigger_pending: true,
            feedback_pending: true,
            ..Default::default()
        };
        run(DualSense {
            api: &EXTENDED_API,
            handle: NonNull::from(&mut fixture).cast(),
        });
        assert_eq!(fixture.touched, enabled.then_some((1, 19, 0.25, 0.75)));
        assert_eq!(fixture.moved, enabled.then_some((2, 3., 4., 5.)));
        assert_eq!(fixture.charge, enabled.then_some((3, 72)));
        assert!(fixture.closed);
    }

    static API: Api = Api {
        extended: None,
        probe,
        open,
        alive,
        update,
        feedback,
        close,
    };

    #[test]
    fn native_report_feedback_and_detach_preserve_control_values() {
        let mut fixture = Fixture {
            feedback_pending: true,
            ..Default::default()
        };
        let target = DualSense {
            api: &API,
            handle: NonNull::from(&mut fixture).cast(),
        };
        let state = State {
            buttons: 0x12000,
            triggers: [7, 81],
            sticks: [i16::MIN, 123, -456, i16::MAX],
        };
        assert!(target.alive());
        assert!(target.update(state));
        assert_eq!(target.feedback(), Some(([22, 11], Some([33, 44, 55]))));
        assert_eq!(target.feedback(), None);
        drop(target);
        assert_eq!(fixture.last, Some(state));
        assert!(fixture.closed);
    }
}
