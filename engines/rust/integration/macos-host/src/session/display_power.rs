use std::{
    ffi::{c_char, c_void, CStr},
    ptr::null,
    sync::Mutex,
    time::{Duration, Instant},
};

const RECHECK: Duration = Duration::from_secs(1);
const WAKE_COOLDOWN: Duration = Duration::from_secs(2);
static LAST_WAKE: Mutex<Option<Instant>> = Mutex::new(None);

pub(super) struct IdleDisplay<T> {
    display: Option<u32>,
    checked: Instant,
    attempted: bool,
    assertion: Option<T>,
}

impl<T> IdleDisplay<T> {
    pub(super) fn new() -> Self {
        Self {
            display: None,
            checked: Instant::now(),
            attempted: false,
            assertion: None,
        }
    }

    pub(super) fn update(
        &mut self,
        display: Option<u32>,
        eligible: &impl Fn(u32) -> bool,
        acquire: &impl Fn() -> Option<T>,
    ) {
        let now = Instant::now();
        if display == self.display && now.duration_since(self.checked) < RECHECK {
            return;
        }
        self.display = display;
        self.checked = now;
        if !display.is_some_and(eligible) {
            self.attempted = false;
            self.assertion = None;
        } else if !self.attempted {
            self.attempted = true;
            self.assertion = acquire();
        }
    }
}

type CfRef = *const c_void;

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOPMAssertionCreateWithName(kind: CfRef, level: u32, name: CfRef, id: *mut u32) -> i32;
    fn IOPMAssertionDeclareUserActivity(name: CfRef, user_type: u32, id: *mut u32) -> i32;
    fn IOPMAssertionRelease(id: u32) -> i32;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGDisplayIsActive(display: u32) -> u32;
    fn CGDisplayIsAsleep(display: u32) -> u32;
    fn CGSessionCopyCurrentDictionary() -> CfRef;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(value: CfRef);
    fn CFStringCreateWithCString(allocator: CfRef, text: *const c_char, encoding: u32) -> CfRef;
    fn CFDictionaryGetValue(dictionary: CfRef, key: CfRef) -> CfRef;
    fn CFNumberGetTypeID() -> usize;
    fn CFGetTypeID(value: CfRef) -> usize;
    fn CFNumberGetValue(number: CfRef, kind: isize, output: *mut i64) -> u8;
    static kCFBooleanTrue: CfRef;
    static kCFBooleanFalse: CfRef;
}

struct OwnedCf(CfRef);

impl OwnedCf {
    fn new(value: CfRef) -> Option<Self> {
        (!value.is_null()).then_some(Self(value))
    }

    fn string(value: &CStr) -> Option<Self> {
        const UTF8: u32 = 0x0800_0100;
        Self::new(unsafe { CFStringCreateWithCString(null(), value.as_ptr(), UTF8) })
    }

    fn get(&self, key: &CStr) -> Option<CfRef> {
        let key = Self::string(key)?;
        Some(unsafe { CFDictionaryGetValue(self.0, key.0) })
    }
}

impl Drop for OwnedCf {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) };
        }
    }
}

pub(super) fn display_can_stay_awake(display: u32) -> bool {
    if display == 0 || unsafe { CGDisplayIsActive(display) == 0 || CGDisplayIsAsleep(display) != 0 }
    {
        return false;
    }
    let Some(session) = OwnedCf::new(unsafe { CGSessionCopyCurrentDictionary() }) else {
        return false;
    };
    // Use the dictionary values of the CoreGraphics session key macros.
    let Some(user) = session.get(c"kCGSSessionUserIDKey") else {
        return false;
    };
    if user.is_null() {
        return false;
    }
    let mut uid = 0i64;
    const SINT64: isize = 4;
    unsafe {
        session.get(c"kCGSSessionOnConsoleKey") == Some(kCFBooleanTrue)
            && session.get(c"kCGSessionLoginDoneKey") == Some(kCFBooleanTrue)
            && session
                .get(c"CGSSessionScreenIsLocked")
                .is_some_and(|locked| locked.is_null() || locked == kCFBooleanFalse)
            && CFGetTypeID(user) == CFNumberGetTypeID()
            && CFNumberGetValue(user, SINT64, &mut uid) != 0
            && uid == i64::from(libc::geteuid())
    }
}

pub(crate) fn screen_locked() -> bool {
    let Some(session) = OwnedCf::new(unsafe { CGSessionCopyCurrentDictionary() }) else {
        return false;
    };
    unsafe { session.get(c"CGSSessionScreenIsLocked") == Some(kCFBooleanTrue) }
}

pub(crate) fn wake_display() -> bool {
    let now = Instant::now();
    {
        let mut last = LAST_WAKE.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|prev| now.duration_since(prev) < WAKE_COOLDOWN) {
            return true;
        }
        *last = Some(now);
    }
    let Some(name) = OwnedCf::string(c"PiuLink remote display wake") else {
        return false;
    };
    const IOPM_USER_ACTIVE_LOCAL: u32 = 0;
    let mut id = 0;
    let status =
        unsafe { IOPMAssertionDeclareUserActivity(name.0, IOPM_USER_ACTIVE_LOCAL, &mut id) };
    if status == 0 {
        if id != 0 {
            let _ = unsafe { IOPMAssertionRelease(id) };
        }
        true
    } else {
        eprintln!("Could not wake the capture display ({status:#x})");
        false
    }
}

pub(super) struct PowerAssertion(u32);

impl PowerAssertion {
    pub(super) fn acquire() -> Option<Self> {
        let kind = OwnedCf::string(c"PreventUserIdleDisplaySleep")?;
        let name = OwnedCf::string(c"PiuLink remote display capture")?;
        let mut id = 0;
        const LEVEL_ON: u32 = 255;
        let status = unsafe { IOPMAssertionCreateWithName(kind.0, LEVEL_ON, name.0, &mut id) };
        if status == 0 {
            Some(Self(id))
        } else {
            eprintln!("Could not keep the capture display awake ({status:#x})");
            None
        }
    }
}

impl Drop for PowerAssertion {
    fn drop(&mut self) {
        let status = unsafe { IOPMAssertionRelease(self.0) };
        if status != 0 {
            eprintln!("Could not release the capture display power request ({status:#x})");
        }
    }
}
