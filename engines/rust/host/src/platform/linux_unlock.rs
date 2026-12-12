use std::{
    env,
    ffi::{c_char, c_int, c_void, CStr, CString},
    mem::transmute,
    process::{Command, Stdio},
    ptr::{null, null_mut},
    sync::{Mutex, OnceLock},
    thread,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

const MAX_CREDENTIAL_CHARS: usize = 128;
const COOLDOWN: Duration = Duration::from_secs(10);
const CALL_TIMEOUT_USEC: u64 = 2_000_000;
const RTLD_LAZY: c_int = 1;
const RTLD_LOCAL: c_int = 0;

const LOGIN_SVC: &CStr = c"org.freedesktop.login1";
const LOGIN_PATH: &CStr = c"/org/freedesktop/login1";
const LOGIN_MGR: &CStr = c"org.freedesktop.login1.Manager";
const LOGIN_SESSION: &CStr = c"org.freedesktop.login1.Session";
const GDM_SVC: &CStr = c"org.gnome.DisplayManager";
const GDM_MGR_PATH: &CStr = c"/org/gnome/DisplayManager/Manager";
const GDM_MGR_IFACE: &CStr = c"org.gnome.DisplayManager.Manager";
const GDM_VERIFIER_PATH: &str = "/org/gnome/DisplayManager/Session";
const GDM_VERIFIER_PATH_C: &CStr = c"/org/gnome/DisplayManager/Session";
const GDM_VERIFIER_IFACE: &CStr = c"org.gnome.DisplayManager.UserVerifier";
const GDM_SERVICE_NAME: &CStr = c"gdm-password";

#[link(name = "dl")]
unsafe extern "C" {
    fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

#[link(name = "c")]
unsafe extern "C" {
    fn free(ptr: *mut c_void);
    fn getuid() -> u32;
    fn geteuid() -> u32;
}

#[allow(non_snake_case)]
struct LibSystemd {
    sd_bus_open_system: unsafe extern "C" fn(*mut *mut c_void) -> c_int,
    sd_bus_new: unsafe extern "C" fn(*mut *mut c_void) -> c_int,
    sd_bus_set_address: unsafe extern "C" fn(*mut c_void, *const c_char) -> c_int,
    sd_bus_set_method_call_timeout: unsafe extern "C" fn(*mut c_void, u64) -> c_int,
    sd_bus_start: unsafe extern "C" fn(*mut c_void) -> c_int,
    sd_bus_flush_close_unref: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
    sd_bus_message_new_method_call: unsafe extern "C" fn(
        *mut c_void,
        *mut *mut c_void,
        *const c_char,
        *const c_char,
        *const c_char,
        *const c_char,
    ) -> c_int,
    sd_bus_message_sensitive: unsafe extern "C" fn(*mut c_void) -> c_int,
    sd_bus_message_append_basic:
        unsafe extern "C" fn(*mut c_void, c_char, *const c_void) -> c_int,
    sd_bus_message_read_basic:
        unsafe extern "C" fn(*mut c_void, c_char, *mut c_void) -> c_int,
    sd_bus_message_unref: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
    sd_bus_call: unsafe extern "C" fn(
        *mut c_void,
        *mut c_void,
        u64,
        *mut c_void,
        *mut *mut c_void,
    ) -> c_int,
    sd_bus_get_property_trivial: unsafe extern "C" fn(
        *mut c_void,
        *const c_char,
        *const c_char,
        *const c_char,
        *const c_char,
        *mut c_void,
        c_char,
        *mut c_void,
    ) -> c_int,
    sd_bus_get_property_string: unsafe extern "C" fn(
        *mut c_void,
        *const c_char,
        *const c_char,
        *const c_char,
        *const c_char,
        *mut c_void,
        *mut *mut c_char,
    ) -> c_int,
    sd_bus_process: unsafe extern "C" fn(*mut c_void, *mut *mut c_void) -> c_int,
    sd_bus_wait: unsafe extern "C" fn(*mut c_void, u64) -> c_int,
    sd_bus_message_is_signal:
        unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char) -> c_int,
    sd_bus_message_get_path: unsafe extern "C" fn(*mut c_void) -> *const c_char,
    sd_bus_message_get_member: unsafe extern "C" fn(*mut c_void) -> *const c_char,
    sd_pid_get_session: unsafe extern "C" fn(i32, *mut *mut c_char) -> c_int,
    sd_uid_get_display: unsafe extern "C" fn(u32, *mut *mut c_char) -> c_int,
    sd_session_get_uid: unsafe extern "C" fn(*const c_char, *mut u32) -> c_int,
    sd_session_is_active: unsafe extern "C" fn(*const c_char) -> c_int,
    sd_session_is_remote: unsafe extern "C" fn(*const c_char) -> c_int,
    sd_session_get_class: unsafe extern "C" fn(*const c_char, *mut *mut c_char) -> c_int,
    sd_session_get_seat: unsafe extern "C" fn(*const c_char, *mut *mut c_char) -> c_int,
    sd_session_get_service: unsafe extern "C" fn(*const c_char, *mut *mut c_char) -> c_int,
    sd_session_get_type: unsafe extern "C" fn(*const c_char, *mut *mut c_char) -> c_int,
}

unsafe impl Send for LibSystemd {}
unsafe impl Sync for LibSystemd {}

fn libsystemd() -> Option<&'static LibSystemd> {
    static LIB: OnceLock<Option<LibSystemd>> = OnceLock::new();
    LIB.get_or_init(|| unsafe {
        let handle = dlopen(c"libsystemd.so.0".as_ptr(), RTLD_LAZY | RTLD_LOCAL);
        if handle.is_null() {
            return None;
        }
        macro_rules! sym {
            ($name:literal) => {{
                let p = dlsym(handle, $name.as_ptr());
                if p.is_null() {
                    return None;
                }
                transmute(p)
            }};
        }
        Some(LibSystemd {
            sd_bus_open_system: sym!(c"sd_bus_open_system"),
            sd_bus_new: sym!(c"sd_bus_new"),
            sd_bus_set_address: sym!(c"sd_bus_set_address"),
            sd_bus_set_method_call_timeout: sym!(c"sd_bus_set_method_call_timeout"),
            sd_bus_start: sym!(c"sd_bus_start"),
            sd_bus_flush_close_unref: sym!(c"sd_bus_flush_close_unref"),
            sd_bus_message_new_method_call: sym!(c"sd_bus_message_new_method_call"),
            sd_bus_message_sensitive: sym!(c"sd_bus_message_sensitive"),
            sd_bus_message_append_basic: sym!(c"sd_bus_message_append_basic"),
            sd_bus_message_read_basic: sym!(c"sd_bus_message_read_basic"),
            sd_bus_message_unref: sym!(c"sd_bus_message_unref"),
            sd_bus_call: sym!(c"sd_bus_call"),
            sd_bus_get_property_trivial: sym!(c"sd_bus_get_property_trivial"),
            sd_bus_get_property_string: sym!(c"sd_bus_get_property_string"),
            sd_bus_process: sym!(c"sd_bus_process"),
            sd_bus_wait: sym!(c"sd_bus_wait"),
            sd_bus_message_is_signal: sym!(c"sd_bus_message_is_signal"),
            sd_bus_message_get_path: sym!(c"sd_bus_message_get_path"),
            sd_bus_message_get_member: sym!(c"sd_bus_message_get_member"),
            sd_pid_get_session: sym!(c"sd_pid_get_session"),
            sd_uid_get_display: sym!(c"sd_uid_get_display"),
            sd_session_get_uid: sym!(c"sd_session_get_uid"),
            sd_session_is_active: sym!(c"sd_session_is_active"),
            sd_session_is_remote: sym!(c"sd_session_is_remote"),
            sd_session_get_class: sym!(c"sd_session_get_class"),
            sd_session_get_seat: sym!(c"sd_session_get_seat"),
            sd_session_get_service: sym!(c"sd_session_get_service"),
            sd_session_get_type: sym!(c"sd_session_get_type"),
        })
    })
    .as_ref()
}

struct Bus(*mut c_void, &'static LibSystemd);
impl Drop for Bus {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { (self.1.sd_bus_flush_close_unref)(self.0) };
        }
    }
}

struct Msg(*mut c_void, &'static LibSystemd);
impl Drop for Msg {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { (self.1.sd_bus_message_unref)(self.0) };
        }
    }
}

fn take_c_string(ptr: *mut c_char) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let text = unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned();
    unsafe { free(ptr.cast()) };
    text
}

fn open_system_bus(lib: &'static LibSystemd) -> Option<Bus> {
    let mut raw = null_mut();
    if unsafe { (lib.sd_bus_open_system)(&mut raw) } < 0 || raw.is_null() {
        return None;
    }
    unsafe { (lib.sd_bus_set_method_call_timeout)(raw, CALL_TIMEOUT_USEC) };
    Some(Bus(raw, lib))
}

fn current_session_id(lib: &'static LibSystemd) -> Option<String> {
    let mut raw = null_mut();
    let uid = unsafe { getuid() };
    let rc = unsafe { (lib.sd_pid_get_session)(0, &mut raw) };
    let id = if rc >= 0 && !raw.is_null() {
        take_c_string(raw)
    } else if unsafe { (lib.sd_uid_get_display)(uid, &mut raw) } >= 0 && !raw.is_null() {
        take_c_string(raw)
    } else {
        return None;
    };
    if let Ok(inherited) = env::var("XDG_SESSION_ID") {
        if !inherited.is_empty() && inherited != id {
            return None;
        }
    }
    (!id.is_empty()).then_some(id)
}

fn login_session_locked_and_user(lib: &'static LibSystemd, session_id: &str) -> Option<(bool, String)> {
    let id_c = CString::new(session_id).ok()?;
    let bus = open_system_bus(lib)?;
    let mut call = null_mut();
    if unsafe {
        (lib.sd_bus_message_new_method_call)(
            bus.0,
            &mut call,
            LOGIN_SVC.as_ptr(),
            LOGIN_PATH.as_ptr(),
            LOGIN_MGR.as_ptr(),
            c"GetSession".as_ptr(),
        )
    } < 0
    {
        return None;
    }
    let call_msg = Msg(call, lib);
    if unsafe {
        (lib.sd_bus_message_append_basic)(call_msg.0, b's' as c_char, id_c.as_ptr().cast())
    } < 0
    {
        return None;
    }
    let mut reply_raw = null_mut();
    if unsafe { (lib.sd_bus_call)(bus.0, call_msg.0, CALL_TIMEOUT_USEC, null_mut(), &mut reply_raw) }
        < 0
        || reply_raw.is_null()
    {
        return None;
    }
    let reply = Msg(reply_raw, lib);
    let mut obj_ptr: *const c_char = null();
    if unsafe {
        (lib.sd_bus_message_read_basic)(reply.0, b'o' as c_char, (&raw mut obj_ptr).cast())
    } <= 0
        || obj_ptr.is_null()
    {
        return None;
    }
    let mut locked: i32 = 0;
    if unsafe {
        (lib.sd_bus_get_property_trivial)(
            bus.0,
            LOGIN_SVC.as_ptr(),
            obj_ptr,
            LOGIN_SESSION.as_ptr(),
            c"LockedHint".as_ptr(),
            null_mut(),
            b'b' as c_char,
            (&raw mut locked).cast(),
        )
    } < 0
    {
        return None;
    }
    let mut name_raw = null_mut();
    let username = if unsafe {
        (lib.sd_bus_get_property_string)(
            bus.0,
            LOGIN_SVC.as_ptr(),
            obj_ptr,
            LOGIN_SESSION.as_ptr(),
            c"Name".as_ptr(),
            null_mut(),
            &mut name_raw,
        )
    } >= 0
    {
        take_c_string(name_raw)
    } else {
        String::new()
    };
    Some((locked != 0, username))
}

fn gdbus_screensaver_locked() -> bool {
    const SERVICES: [(&str, &str); 5] = [
        ("org.freedesktop.ScreenSaver", "/ScreenSaver"),
        ("org.gnome.ScreenSaver", "/org/gnome/ScreenSaver"),
        ("org.cinnamon.ScreenSaver", "/org/cinnamon/ScreenSaver"),
        ("org.mate.ScreenSaver", "/org/mate/ScreenSaver"),
        ("org.xfce.ScreenSaver", "/org/xfce/ScreenSaver"),
    ];
    for (dest, path) in SERVICES {
        let method = format!("{dest}.GetActive");
        let Ok(out) = Command::new("gdbus")
            .args([
                "call", "--session", "--dest", dest, "--object-path", path, "--method", &method,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output()
        else {
            continue;
        };
        if out.status.success() {
            let text = String::from_utf8_lossy(&out.stdout);
            if text.contains("true") {
                return true;
            }
        }
    }
    false
}

pub(crate) fn is_screen_locked() -> bool {
    if let Some(lib) = libsystemd() {
        if let Some(id) = current_session_id(lib) {
            if let Some((locked, _)) = login_session_locked_and_user(lib, &id) {
                return locked;
            }
        }
    }
    gdbus_screensaver_locked()
}

struct GuardState {
    in_progress: bool,
    last_attempt: Option<Instant>,
}

impl GuardState {
    fn try_begin(&mut self, now: Instant) -> bool {
        if self.in_progress
            || self
                .last_attempt
                .is_some_and(|prev| now.saturating_duration_since(prev) < COOLDOWN)
        {
            return false;
        }
        self.in_progress = true;
        self.last_attempt = Some(now);
        true
    }

    fn finish(&mut self) {
        self.in_progress = false;
    }
}

static GUARD: Mutex<GuardState> = Mutex::new(GuardState {
    in_progress: false,
    last_attempt: None,
});

struct ActiveGuard;
impl Drop for ActiveGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = GUARD.lock() {
            guard.finish();
        }
    }
}

pub(crate) fn valid_credential(credential: &str) -> bool {
    !credential.is_empty()
        && credential.encode_utf16().count() <= MAX_CREDENTIAL_CHARS
        && !credential.contains('\0')
}

pub(crate) fn trigger(credential: Zeroizing<String>) -> &'static str {
    if !valid_credential(&credential) {
        return "unavailable";
    }
    if !is_screen_locked() {
        return "already_unlocked";
    }
    let Some(lib) = libsystemd() else { return "unavailable" };
    let Some(console) = detect_gnome_locked_console(lib) else { return "unavailable" };
    {
        let mut guard = GUARD.lock().unwrap_or_else(|e| e.into_inner());
        if !guard.try_begin(Instant::now()) {
            return "cooldown";
        }
    }
    if thread::Builder::new()
        .name("piulink-auto-unlock".into())
        .spawn(move || {
            let _guard = ActiveGuard;
            // Bind the credential to the verified GDM authentication transaction.
            let _ = gdm_reauthenticate(lib, &console, &credential);
        })
        .is_err()
    {
        if let Ok(mut guard) = GUARD.lock() {
            guard.finish();
        }
        return "unavailable";
    }
    "started"
}

#[derive(Clone)]
struct GnomeConsole {
    session_id: String,
    username: String,
}

fn detect_gnome_locked_console(lib: &'static LibSystemd) -> Option<GnomeConsole> {
    let uid = unsafe { getuid() };
    let euid = unsafe { geteuid() };
    if uid == 0 || euid != uid {
        return None;
    }
    let desktop = env::var("XDG_CURRENT_DESKTOP").ok()?;
    if !format!(":{desktop}:").contains(":GNOME:") {
        return None;
    }
    let id = current_session_id(lib)?;
    let id_c = CString::new(id.as_str()).ok()?;
    let mut owner: u32 = u32::MAX;
    if unsafe { (lib.sd_session_get_uid)(id_c.as_ptr(), &mut owner) } < 0 || owner != uid {
        return None;
    }
    if unsafe { (lib.sd_session_is_active)(id_c.as_ptr()) } <= 0
        || unsafe { (lib.sd_session_is_remote)(id_c.as_ptr()) } != 0
    {
        return None;
    }
    let prop = |func: unsafe extern "C" fn(*const c_char, *mut *mut c_char) -> c_int| {
        let mut raw = null_mut();
        if unsafe { func(id_c.as_ptr(), &mut raw) } >= 0 {
            take_c_string(raw)
        } else {
            String::new()
        }
    };
    if prop(lib.sd_session_get_class) != "user"
        || prop(lib.sd_session_get_seat).is_empty()
        || !prop(lib.sd_session_get_service).starts_with("gdm-")
    {
        return None;
    }
    let session_type = prop(lib.sd_session_get_type);
    if session_type != "wayland" && session_type != "x11" {
        return None;
    }
    let (locked, username) = login_session_locked_and_user(lib, &id)?;
    if !locked || username.is_empty() {
        return None;
    }
    let gsettings_ok = Command::new("/usr/bin/gsettings")
        .args(["get", "org.gnome.login-screen", "enable-password-authentication"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .is_ok_and(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).trim() == "true");
    if !gsettings_ok {
        return None;
    }
    Some(GnomeConsole {
        session_id: id,
        username,
    })
}

enum GdmOutcome {
    Accepted,
    Rejected,
    Unavailable,
}

fn gdm_reauthenticate(
    lib: &'static LibSystemd,
    console: &GnomeConsole,
    credential: &Zeroizing<String>,
) -> GdmOutcome {
    let Some(system) = open_system_bus(lib) else {
        return GdmOutcome::Unavailable;
    };
    let Ok(username_c) = CString::new(console.username.as_str()) else {
        return GdmOutcome::Unavailable;
    };
    let mut open_call = null_mut();
    if unsafe {
        (lib.sd_bus_message_new_method_call)(
            system.0,
            &mut open_call,
            GDM_SVC.as_ptr(),
            GDM_MGR_PATH.as_ptr(),
            GDM_MGR_IFACE.as_ptr(),
            c"OpenReauthenticationChannel".as_ptr(),
        )
    } < 0
    {
        return GdmOutcome::Unavailable;
    }
    let open_msg = Msg(open_call, lib);
    if unsafe {
        (lib.sd_bus_message_append_basic)(open_msg.0, b's' as c_char, username_c.as_ptr().cast())
    } < 0
    {
        return GdmOutcome::Unavailable;
    }
    let mut open_reply_raw = null_mut();
    if unsafe {
        (lib.sd_bus_call)(
            system.0,
            open_msg.0,
            CALL_TIMEOUT_USEC,
            null_mut(),
            &mut open_reply_raw,
        )
    } < 0
        || open_reply_raw.is_null()
    {
        return GdmOutcome::Unavailable;
    }
    let open_reply = Msg(open_reply_raw, lib);
    let mut addr_ptr: *const c_char = null();
    if unsafe {
        (lib.sd_bus_message_read_basic)(open_reply.0, b's' as c_char, (&raw mut addr_ptr).cast())
    } <= 0
        || addr_ptr.is_null()
    {
        return GdmOutcome::Unavailable;
    }
    let addr = unsafe { CStr::from_ptr(addr_ptr) };
    if !addr.to_string_lossy().starts_with("unix:") {
        return GdmOutcome::Unavailable;
    }
    let mut peer_raw = null_mut();
    if unsafe { (lib.sd_bus_new)(&mut peer_raw) } < 0 || peer_raw.is_null() {
        return GdmOutcome::Unavailable;
    }
    let peer = Bus(peer_raw, lib);
    if unsafe { (lib.sd_bus_set_address)(peer.0, addr_ptr) } < 0
        || unsafe { (lib.sd_bus_set_method_call_timeout)(peer.0, CALL_TIMEOUT_USEC) } < 0
        || unsafe { (lib.sd_bus_start)(peer.0) } < 0
    {
        return GdmOutcome::Unavailable;
    }

    let mut begin_call = null_mut();
    if unsafe {
        (lib.sd_bus_message_new_method_call)(
            peer.0,
            &mut begin_call,
            null(),
            GDM_VERIFIER_PATH_C.as_ptr(),
            GDM_VERIFIER_IFACE.as_ptr(),
            c"BeginVerificationForUser".as_ptr(),
        )
    } < 0
    {
        return GdmOutcome::Unavailable;
    }
    let begin_msg = Msg(begin_call, lib);
    if unsafe {
        (lib.sd_bus_message_append_basic)(
            begin_msg.0,
            b's' as c_char,
            GDM_SERVICE_NAME.as_ptr().cast(),
        )
    } < 0
        || unsafe {
            (lib.sd_bus_message_append_basic)(
                begin_msg.0,
                b's' as c_char,
                username_c.as_ptr().cast(),
            )
        } < 0
    {
        return GdmOutcome::Unavailable;
    }
    let mut begin_reply = null_mut();
    if unsafe {
        (lib.sd_bus_call)(
            peer.0,
            begin_msg.0,
            CALL_TIMEOUT_USEC,
            null_mut(),
            &mut begin_reply,
        )
    } < 0
    {
        return GdmOutcome::Unavailable;
    }
    if !begin_reply.is_null() {
        drop(Msg(begin_reply, lib));
    }

    let deadline = Instant::now() + Duration::from_secs(15);
    let mut answered = false;
    while Instant::now() < deadline {
        let mut raw_sig = null_mut();
        let rc = unsafe { (lib.sd_bus_process)(peer.0, &mut raw_sig) };
        let sig = Msg(raw_sig, lib);
        if rc < 0 {
            break;
        }
        if rc == 0 {
            if unsafe { (lib.sd_bus_wait)(peer.0, 100_000) } < 0 {
                break;
            }
            continue;
        }
        if sig.0.is_null()
            || unsafe { (lib.sd_bus_message_is_signal)(sig.0, GDM_VERIFIER_IFACE.as_ptr(), null()) }
                == 0
        {
            continue;
        }
        let path_ptr = unsafe { (lib.sd_bus_message_get_path)(sig.0) };
        if path_ptr.is_null()
            || unsafe { CStr::from_ptr(path_ptr) }.to_str() != Ok(GDM_VERIFIER_PATH)
        {
            continue;
        }
        let mut svc_ptr: *const c_char = null();
        if unsafe {
            (lib.sd_bus_message_read_basic)(sig.0, b's' as c_char, (&raw mut svc_ptr).cast())
        } <= 0
            || svc_ptr.is_null()
            || unsafe { CStr::from_ptr(svc_ptr) } != GDM_SERVICE_NAME
        {
            continue;
        }
        let member_ptr = unsafe { (lib.sd_bus_message_get_member)(sig.0) };
        if member_ptr.is_null() {
            continue;
        }
        let Ok(member) = unsafe { CStr::from_ptr(member_ptr) }.to_str() else {
            continue;
        };
        match member {
            "SecretInfoQuery" => {
                if answered
                    || !login_session_locked_and_user(lib, &console.session_id)
                        .is_some_and(|(locked, _)| locked)
                {
                    break;
                }
                let Ok(secret_c) = CString::new(credential.as_str())
                    .map(|text| Zeroizing::new(text.into_bytes_with_nul())) else {
                    break;
                };
                let mut ans_raw = null_mut();
                if unsafe {
                    (lib.sd_bus_message_new_method_call)(
                        peer.0,
                        &mut ans_raw,
                        null(),
                        GDM_VERIFIER_PATH_C.as_ptr(),
                        GDM_VERIFIER_IFACE.as_ptr(),
                        c"AnswerQuery".as_ptr(),
                    )
                } < 0
                {
                    break;
                }
                let ans = Msg(ans_raw, lib);
                unsafe { (lib.sd_bus_message_sensitive)(ans.0) };
                if unsafe {
                    (lib.sd_bus_message_append_basic)(
                        ans.0,
                        b's' as c_char,
                        GDM_SERVICE_NAME.as_ptr().cast(),
                    )
                } < 0
                    || unsafe {
                        (lib.sd_bus_message_append_basic)(
                            ans.0,
                            b's' as c_char,
                            secret_c.as_ptr().cast(),
                        )
                    } < 0
                {
                    break;
                }
                let mut ans_reply = null_mut();
                if unsafe {
                    (lib.sd_bus_call)(peer.0, ans.0, CALL_TIMEOUT_USEC, null_mut(), &mut ans_reply)
                } < 0
                {
                    break;
                }
                if !ans_reply.is_null() {
                    drop(Msg(ans_reply, lib));
                }
                answered = true;
            }
            "VerificationComplete" => {
                if !answered {
                    break;
                }
                let unlock_deadline = Instant::now() + Duration::from_secs(5);
                while Instant::now() < unlock_deadline {
                    if !is_screen_locked() {
                        return GdmOutcome::Accepted;
                    }
                    thread::sleep(Duration::from_millis(100));
                }
                break;
            }
            "VerificationFailed" => {
                return if answered {
                    GdmOutcome::Rejected
                } else {
                    GdmOutcome::Unavailable
                };
            }
            "InfoQuery" | "ServiceUnavailable" | "ConversationStopped" => break,
            _ => {}
        }
    }
    GdmOutcome::Unavailable
}
