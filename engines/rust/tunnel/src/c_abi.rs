//! Portable C ABI for `piulink-tunnel` (used by iOS, macOS, HarmonyOS, and C/ObjC/Swift shells).

use crate::{mobile_compat, updates, Config, InputConfig, Role, TunnelSession};
use std::{
    ffi::{c_char, c_int, c_void, CStr, CString},
    path::Path,
    ptr, slice,
};

fn cstr_to_str<'a>(p: *const c_char) -> Result<&'a str, String> {
    if p.is_null() {
        return Ok("");
    }
    unsafe { CStr::from_ptr(p) }
        .to_str()
        .map_err(|_| "invalid UTF-8 string".to_string())
}

fn write_out_cstr(out: *mut *mut c_char, value: &str) {
    if out.is_null() {
        return;
    }
    let clean = value.replace('\0', " ");
    if let Ok(cs) = CString::new(clean) {
        unsafe { *out = cs.into_raw() };
    }
}

#[no_mangle]
pub unsafe extern "C" fn pl_tunnel_free_string(ptr: *mut c_char) {
    if !ptr.is_null() {
        drop(CString::from_raw(ptr));
    }
}

#[no_mangle]
pub unsafe extern "C" fn pl_tunnel_start_json(
    config_json: *const c_char,
    error_out: *mut *mut c_char,
) -> *mut TunnelSession {
    let res = (|| -> Result<TunnelSession, String> {
        let raw = cstr_to_str(config_json)?;
        let input: InputConfig =
            serde_json::from_str(raw).map_err(|_| "invalid PiuLink tunnel configuration".to_string())?;
        let ephemeral = input.role == Role::Source;
        let cfg = Config::from_input(input, ephemeral, 0);
        TunnelSession::start(cfg, None)
    })();
    match res {
        Ok(s) => Box::into_raw(Box::new(s)),
        Err(e) => {
            write_out_cstr(error_out, &e);
            ptr::null_mut()
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn pl_tunnel_start_invite(
    link: *const c_char,
    cert_pem: *const u8,
    cert_len: usize,
    key_pem: *const u8,
    key_len: usize,
    pinned_der: *const u8,
    pinned_len: usize,
    error_out: *mut *mut c_char,
) -> *mut TunnelSession {
    let res = (|| -> Result<TunnelSession, String> {
        let link_str = cstr_to_str(link)?;
        let cert = if cert_pem.is_null() || cert_len == 0 {
            &[][..]
        } else {
            slice::from_raw_parts(cert_pem, cert_len)
        };
        let key = if key_pem.is_null() || key_len == 0 {
            &[][..]
        } else {
            slice::from_raw_parts(key_pem, key_len)
        };
        let pinned = if pinned_der.is_null() || pinned_len == 0 {
            &[][..]
        } else {
            slice::from_raw_parts(pinned_der, pinned_len)
        };
        mobile_compat::start_invite(link_str, cert, key, pinned)
    })();
    match res {
        Ok(s) => Box::into_raw(Box::new(s)),
        Err(e) => {
            write_out_cstr(error_out, &e);
            ptr::null_mut()
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn pl_tunnel_alive(session: *const TunnelSession) -> c_int {
    if session.is_null() {
        0
    } else {
        i32::from((*session).alive())
    }
}

#[no_mangle]
pub unsafe extern "C" fn pl_tunnel_file_transfer_port(session: *const TunnelSession) -> c_int {
    if session.is_null() {
        0
    } else {
        (*session).file_transfer_local_port() as c_int
    }
}

#[no_mangle]
pub unsafe extern "C" fn pl_tunnel_peer_address(session: *const TunnelSession) -> *mut c_char {
    let s = if session.is_null() {
        ""
    } else {
        (*session).peer_address()
    };
    CString::new(s).map(CString::into_raw).unwrap_or(ptr::null_mut())
}

#[no_mangle]
pub unsafe extern "C" fn pl_tunnel_stats_json(session: *const TunnelSession) -> *mut c_char {
    let json = if session.is_null() {
        "{}".to_owned()
    } else {
        serde_json::to_string(&(*session).stats()).unwrap_or_else(|_| "{}".into())
    };
    CString::new(json).map(CString::into_raw).unwrap_or(ptr::null_mut())
}

#[no_mangle]
pub unsafe extern "C" fn pl_tunnel_stop(session: *mut TunnelSession) {
    if !session.is_null() {
        let boxed = Box::from_raw(session);
        boxed.stop();
    }
}

#[no_mangle]
pub unsafe extern "C" fn pl_mobile_parse_access_invite(
    link: *const c_char,
    error_out: *mut *mut c_char,
) -> *mut c_char {
    match cstr_to_str(link).and_then(mobile_compat::parse_access_invite) {
        Ok(inv) => CString::new(serde_json::to_string(&inv).unwrap_or_default())
            .map(CString::into_raw)
            .unwrap_or(ptr::null_mut()),
        Err(e) => {
            write_out_cstr(error_out, &e);
            ptr::null_mut()
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn pl_mobile_certificate_pin(
    der: *const u8,
    der_len: usize,
    error_out: *mut *mut c_char,
) -> *mut c_char {
    let bytes = if der.is_null() || der_len == 0 {
        &[][..]
    } else {
        slice::from_raw_parts(der, der_len)
    };
    match mobile_compat::certificate_pin(bytes) {
        Ok(pin) => CString::new(pin).map(CString::into_raw).unwrap_or(ptr::null_mut()),
        Err(e) => {
            write_out_cstr(error_out, &e);
            ptr::null_mut()
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn pl_mobile_read_access_pin(
    host: *const c_char,
    error_out: *mut *mut c_char,
) -> *mut c_char {
    pl_mobile_read_access_pin_at(host, 0, error_out)
}

#[no_mangle]
pub unsafe extern "C" fn pl_mobile_read_access_pin_at(
    host: *const c_char,
    companion_port: u16,
    error_out: *mut *mut c_char,
) -> *mut c_char {
    match cstr_to_str(host).and_then(|h| mobile_compat::read_access_pin_at(h, companion_port)) {
        Ok(pin) => CString::new(pin).map(CString::into_raw).unwrap_or(ptr::null_mut()),
        Err(e) => {
            write_out_cstr(error_out, &e);
            ptr::null_mut()
        }
    }
}

pub type PlSignCallback = Option<
    unsafe extern "C" fn(
        ctx: *mut c_void,
        transcript: *const u8,
        transcript_len: usize,
        sig_out: *mut u8,
        sig_cap: usize,
        sig_len_out: *mut usize,
    ) -> c_int,
>;

#[no_mangle]
pub unsafe extern "C" fn pl_mobile_authorize_device(
    host: *const c_char,
    pin: *const c_char,
    cert_pem: *const u8,
    cert_len: usize,
    key_pem: *const u8,
    key_len: usize,
    pub_key: *const u8,
    pub_len: usize,
    sign_cb: PlSignCallback,
    sign_ctx: *mut c_void,
    name: *const c_char,
    password: *const c_char,
    secret: *const c_char,
    once: c_int,
    error_out: *mut *mut c_char,
) -> *mut c_char {
    pl_mobile_authorize_device_at(
        host,
        mobile_compat::DEFAULT_COMPANION_PORT,
        pin,
        cert_pem,
        cert_len,
        key_pem,
        key_len,
        pub_key,
        pub_len,
        sign_cb,
        sign_ctx,
        name,
        password,
        secret,
        once,
        error_out,
    )
}

#[no_mangle]
pub unsafe extern "C" fn pl_mobile_authorize_device_at(
    host: *const c_char,
    companion_port: u16,
    pin: *const c_char,
    cert_pem: *const u8,
    cert_len: usize,
    key_pem: *const u8,
    key_len: usize,
    pub_key: *const u8,
    pub_len: usize,
    sign_cb: PlSignCallback,
    sign_ctx: *mut c_void,
    name: *const c_char,
    password: *const c_char,
    secret: *const c_char,
    once: c_int,
    error_out: *mut *mut c_char,
) -> *mut c_char {
    let res = (|| -> Result<mobile_compat::AccessGrant, String> {
        let host_s = cstr_to_str(host)?;
        let pin_s = cstr_to_str(pin)?;
        let name_s = cstr_to_str(name)?;
        let pass_s = cstr_to_str(password)?;
        let sec_s = cstr_to_str(secret)?;
        let cert = if cert_pem.is_null() || cert_len == 0 {
            &[][..]
        } else {
            slice::from_raw_parts(cert_pem, cert_len)
        };
        let key = if key_pem.is_null() || key_len == 0 {
            &[][..]
        } else {
            slice::from_raw_parts(key_pem, key_len)
        };
        let pk = if pub_key.is_null() || pub_len == 0 {
            &[][..]
        } else {
            slice::from_raw_parts(pub_key, pub_len)
        };
        let cb = sign_cb.ok_or_else(|| "missing device signer".to_string())?;
        mobile_compat::authorize_device_at(
            host_s,
            companion_port,
            pin_s,
            cert,
            key,
            pk,
            |transcript| {
                let mut buf = vec![0u8; 512];
                let mut written = 0usize;
                let rc = cb(
                    sign_ctx,
                    transcript.as_ptr(),
                    transcript.len(),
                    buf.as_mut_ptr(),
                    buf.len(),
                    &mut written,
                );
                if rc != 0 || written == 0 || written > buf.len() {
                    return Err("device key signature failed".into());
                }
                buf.truncate(written);
                Ok(buf)
            },
            name_s,
            pass_s,
            sec_s,
            once != 0,
        )
    })();
    match res {
        Ok(grant) => CString::new(serde_json::to_string(&grant).unwrap_or_default())
            .map(CString::into_raw)
            .unwrap_or(ptr::null_mut()),
        Err(e) => {
            write_out_cstr(error_out, &e);
            ptr::null_mut()
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn pl_mobile_prepare_desktop(
    host: *const c_char,
    pin: *const c_char,
    cert_pem: *const u8,
    cert_len: usize,
    key_pem: *const u8,
    key_len: usize,
    permit: *const c_char,
    request_id: *const c_char,
    error_out: *mut *mut c_char,
) -> c_int {
    let res = (|| -> Result<(), String> {
        let cert = if cert_pem.is_null() || cert_len == 0 {
            &[][..]
        } else {
            slice::from_raw_parts(cert_pem, cert_len)
        };
        let key = if key_pem.is_null() || key_len == 0 {
            &[][..]
        } else {
            slice::from_raw_parts(key_pem, key_len)
        };
        mobile_compat::prepare_desktop(
            cstr_to_str(host)?,
            cstr_to_str(pin)?,
            cert,
            key,
            cstr_to_str(permit)?,
            cstr_to_str(request_id)?,
        )
    })();
    match res {
        Ok(()) => 0,
        Err(e) => {
            write_out_cstr(error_out, &e);
            -1
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn pl_mobile_check_update(
    channel: *const c_char,
    installed: *const c_char,
    error_out: *mut *mut c_char,
) -> *mut c_char {
    let res = (|| -> Result<String, String> {
        let rel = updates::check(cstr_to_str(channel)?, cstr_to_str(installed)?)?;
        serde_json::to_string(&rel).map_err(|e| e.to_string())
    })();
    match res {
        Ok(json) => CString::new(json).map(CString::into_raw).unwrap_or(ptr::null_mut()),
        Err(e) => {
            write_out_cstr(error_out, &e);
            ptr::null_mut()
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn pl_mobile_prepare_update(
    channel: *const c_char,
    installed: *const c_char,
    cache: *const c_char,
    seed: *const c_char,
    error_out: *mut *mut c_char,
) -> *mut c_char {
    let res = (|| -> Result<String, String> {
        let out = updates::prepare(
            cstr_to_str(channel)?,
            cstr_to_str(installed)?,
            cstr_to_str(cache)?,
            cstr_to_str(seed)?,
        )?;
        serde_json::to_string(&out).map_err(|e| e.to_string())
    })();
    match res {
        Ok(json) => CString::new(json).map(CString::into_raw).unwrap_or(ptr::null_mut()),
        Err(e) => {
            write_out_cstr(error_out, &e);
            ptr::null_mut()
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn pl_mobile_prepare_confirmed_update(
    channel: *const c_char,
    installed: *const c_char,
    cache: *const c_char,
    seed: *const c_char,
    version: *const c_char,
    sha256: *const c_char,
    error_out: *mut *mut c_char,
) -> *mut c_char {
    let res = (|| -> Result<String, String> {
        let out = updates::prepare_confirmed(
            cstr_to_str(channel)?,
            cstr_to_str(installed)?,
            cstr_to_str(cache)?,
            cstr_to_str(seed)?,
            cstr_to_str(version)?,
            cstr_to_str(sha256)?,
        )?;
        serde_json::to_string(&out).map_err(|e| e.to_string())
    })();
    match res {
        Ok(json) => CString::new(json).map(CString::into_raw).unwrap_or(ptr::null_mut()),
        Err(e) => {
            write_out_cstr(error_out, &e);
            ptr::null_mut()
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn pl_mobile_read_display_inventory(
    host: *const c_char,
    pin: *const c_char,
    cert: *const u8,
    cert_len: usize,
    key: *const u8,
    key_len: usize,
    error_out: *mut *mut c_char,
) -> *mut c_char {
    pl_mobile_read_display_inventory_at(
        host,
        mobile_compat::DEFAULT_COMPANION_PORT,
        pin,
        cert,
        cert_len,
        key,
        key_len,
        error_out,
    )
}

#[no_mangle]
pub unsafe extern "C" fn pl_mobile_read_display_inventory_at(
    host: *const c_char,
    companion_port: u16,
    pin: *const c_char,
    cert: *const u8,
    cert_len: usize,
    key: *const u8,
    key_len: usize,
    error_out: *mut *mut c_char,
) -> *mut c_char {
    let result = (|| {
        let inventory = mobile_compat::read_display_inventory_at(
            cstr_to_str(host)?,
            companion_port,
            cstr_to_str(pin)?,
            mobile_bytes(cert, cert_len),
            mobile_bytes(key, key_len),
        )?;
        serde_json::to_string(&inventory).map_err(|err| err.to_string())
    })();
    match result {
        Ok(json) => CString::new(json)
            .map(CString::into_raw)
            .unwrap_or(ptr::null_mut()),
        Err(err) => {
            write_out_cstr(error_out, &err);
            ptr::null_mut()
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn pl_mobile_mac_session_displays(
    host: *const c_char,
    companion_port: u16,
    pin: *const c_char,
    cert: *const u8,
    cert_len: usize,
    key: *const u8,
    key_len: usize,
    session: *const c_char,
    expected: *const c_char,
    target: *const c_char,
    error_out: *mut *mut c_char,
) -> *mut c_char {
    let result = (|| {
        let outputs = mobile_compat::mac_session_displays(
            cstr_to_str(host)?,
            companion_port,
            cstr_to_str(pin)?,
            mobile_bytes(cert, cert_len),
            mobile_bytes(key, key_len),
            cstr_to_str(session)?,
            cstr_to_str(expected)?,
            cstr_to_str(target)?,
        )?;
        serde_json::to_string(&outputs).map_err(|error| error.to_string())
    })();
    match result {
        Ok(json) => CString::new(json)
            .map(CString::into_raw)
            .unwrap_or(ptr::null_mut()),
        Err(error) => {
            write_out_cstr(error_out, &error);
            ptr::null_mut()
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn pl_mobile_windows_session_display(
    host: *const c_char,
    companion_port: u16,
    pin: *const c_char,
    cert: *const u8,
    cert_len: usize,
    key: *const u8,
    key_len: usize,
    session: *const c_char,
    switch_to: std::os::raw::c_int,
    output: *const c_char,
    width: u32,
    height: u32,
    fps: u32,
    error_out: *mut *mut c_char,
) -> *mut c_char {
    let result = (|| {
        let mode = match switch_to {
            -1 => None,
            0 => Some(mobile_compat::WindowsDisplayChange::SuperScreen(false)),
            1 => Some(mobile_compat::WindowsDisplayChange::SuperScreen(true)),
            2 => Some(mobile_compat::WindowsDisplayChange::PhysicalMode {
                key: cstr_to_str(output)?,
                mode: mobile_compat::WindowsDesktopMode { width, height, fps },
            }),
            3 => Some(mobile_compat::WindowsDisplayChange::StreamMode {
                key: cstr_to_str(output)?,
                fps,
            }),
            _ => return Err("invalid Windows session display action".to_string()),
        };
        let state = mobile_compat::windows_super_screen(
            cstr_to_str(host)?,
            companion_port,
            cstr_to_str(pin)?,
            mobile_bytes(cert, cert_len),
            mobile_bytes(key, key_len),
            cstr_to_str(session)?,
            mode,
        )?;
        serde_json::to_string(&state).map_err(|error| error.to_string())
    })();
    match result {
        Ok(json) => CString::new(json).map(CString::into_raw).unwrap_or(ptr::null_mut()),
        Err(error) => {
            write_out_cstr(error_out, &error);
            ptr::null_mut()
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn pl_mobile_query_text_focus(
    host: *const c_char,
    companion_port: u16,
    pin: *const c_char,
    cert: *const u8,
    cert_len: usize,
    key: *const u8,
    key_len: usize,
    session: *const c_char,
    error_out: *mut *mut c_char,
) -> std::os::raw::c_int {
    let result = (|| {
        mobile_compat::query_text_input_focus(
            cstr_to_str(host)?,
            companion_port,
            cstr_to_str(pin)?,
            mobile_bytes(cert, cert_len),
            mobile_bytes(key, key_len),
            cstr_to_str(session)?,
        )
    })();
    match result {
        Ok(true) => 1,
        Ok(false) => 0,
        Err(error) => {
            write_out_cstr(error_out, &error);
            -1
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn pl_mobile_prepare_desktop_on_display(
    host: *const c_char,
    pin: *const c_char,
    cert: *const u8,
    cert_len: usize,
    key: *const u8,
    key_len: usize,
    permit: *const c_char,
    request_id: *const c_char,
    display_id: *const c_char,
    exclusive: c_int,
    error_out: *mut *mut c_char,
) -> c_int {
    pl_mobile_prepare_desktop_on_display_at(
        host,
        mobile_compat::DEFAULT_COMPANION_PORT,
        pin,
        cert,
        cert_len,
        key,
        key_len,
        permit,
        request_id,
        display_id,
        exclusive,
        error_out,
    )
}

#[no_mangle]
pub unsafe extern "C" fn pl_mobile_prepare_desktop_on_display_at(
    host: *const c_char,
    companion_port: u16,
    pin: *const c_char,
    cert: *const u8,
    cert_len: usize,
    key: *const u8,
    key_len: usize,
    permit: *const c_char,
    request_id: *const c_char,
    display_id: *const c_char,
    exclusive: c_int,
    error_out: *mut *mut c_char,
) -> c_int {
    let result = (|| {
        mobile_compat::prepare_desktop_on_display_at(
            cstr_to_str(host)?,
            companion_port,
            cstr_to_str(pin)?,
            mobile_bytes(cert, cert_len),
            mobile_bytes(key, key_len),
            cstr_to_str(permit)?,
            cstr_to_str(request_id)?,
            cstr_to_str(display_id)?,
            exclusive != 0,
        )
    })();
    mobile_result(result, error_out)
}

#[no_mangle]
pub unsafe extern "C" fn pl_mobile_abort_desktop(
    host: *const c_char,
    pin: *const c_char,
    cert: *const u8,
    cert_len: usize,
    key: *const u8,
    key_len: usize,
    request_id: *const c_char,
    error_out: *mut *mut c_char,
) -> c_int {
    pl_mobile_abort_desktop_at(
        host,
        mobile_compat::DEFAULT_COMPANION_PORT,
        pin,
        cert,
        cert_len,
        key,
        key_len,
        request_id,
        error_out,
    )
}

#[no_mangle]
pub unsafe extern "C" fn pl_mobile_abort_desktop_at(
    host: *const c_char,
    companion_port: u16,
    pin: *const c_char,
    cert: *const u8,
    cert_len: usize,
    key: *const u8,
    key_len: usize,
    request_id: *const c_char,
    error_out: *mut *mut c_char,
) -> c_int {
    let result = (|| {
        mobile_compat::abort_desktop_at(
            cstr_to_str(host)?,
            companion_port,
            cstr_to_str(pin)?,
            mobile_bytes(cert, cert_len),
            mobile_bytes(key, key_len),
            cstr_to_str(request_id)?,
        )
    })();
    mobile_result(result, error_out)
}

#[no_mangle]
pub unsafe extern "C" fn pl_mobile_read_pinned_server_info(
    host: *const c_char,
    https_port: u16,
    pin: *const c_char,
    cert: *const u8,
    cert_len: usize,
    key: *const u8,
    key_len: usize,
    error_out: *mut *mut c_char,
) -> *mut c_char {
    let result = (|| {
        mobile_compat::read_pinned_server_info(
            cstr_to_str(host)?,
            https_port,
            cstr_to_str(pin)?,
            mobile_bytes(cert, cert_len),
            mobile_bytes(key, key_len),
        )
    })();
    match result {
        Ok(xml) => CString::new(xml)
            .map(CString::into_raw)
            .unwrap_or(ptr::null_mut()),
        Err(err) => {
            write_out_cstr(error_out, &err);
            ptr::null_mut()
        }
    }
}

unsafe fn mobile_bytes<'a>(bytes: *const u8, length: usize) -> &'a [u8] {
    if bytes.is_null() || length == 0 {
        &[]
    } else {
        slice::from_raw_parts(bytes, length)
    }
}

fn mobile_result(result: Result<(), String>, error_out: *mut *mut c_char) -> c_int {
    match result {
        Ok(()) => 0,
        Err(err) => {
            write_out_cstr(error_out, &err);
            -1
        }
    }
}

/// Sends a regular file to a previously paired receiver. The caller owns the supplied
/// bytes, opaque context and callbacks until this synchronous call has returned.
/// Returns 0 for a positive receipt, -1 for a transfer failure or explicit rejection,
/// and -2 if the receiver may have saved the file but did not confirm doing so.
#[no_mangle]
pub unsafe extern "C" fn pl_mobile_send_file(
    host: *const c_char,
    companion_port: u16,
    tunnel_file_port: u16,
    host_certificate: *const u8,
    host_certificate_len: usize,
    client_certificate: *const u8,
    client_certificate_len: usize,
    client_key: *const u8,
    client_key_len: usize,
    device_name: *const c_char,
    path: *const c_char,
    active: Option<unsafe extern "C" fn(*mut c_void) -> c_int>,
    progress: Option<unsafe extern "C" fn(*mut c_void, u64, u64)>,
    context: *mut c_void,
    error_out: *mut *mut c_char,
) -> c_int {
    let result = (|| {
        if host_certificate.is_null()
            || client_certificate.is_null()
            || client_key.is_null()
            || !(1..=64 * 1024).contains(&host_certificate_len)
            || !(1..=64 * 1024).contains(&client_certificate_len)
            || !(1..=64 * 1024).contains(&client_key_len)
        {
            return Err("A saved host certificate and a valid client identity are required.".into());
        }
        let request = mobile_compat::FileSend {
            host: cstr_to_str(host)?,
            companion_port,
            tunnel_file_port,
            host_certificate: slice::from_raw_parts(host_certificate, host_certificate_len),
            client_certificate_pem: slice::from_raw_parts(
                client_certificate,
                client_certificate_len,
            ),
            client_key_pem: slice::from_raw_parts(client_key, client_key_len),
            device_name: cstr_to_str(device_name)?,
            path: Path::new(cstr_to_str(path)?),
        };
        mobile_compat::send_file(
            request,
            || active.is_none_or(|callback| callback(context) != 0),
            |sent, total| {
                if let Some(callback) = progress {
                    callback(context, sent, total);
                }
            },
        )
    })();
    match result {
        Ok(()) => 0,
        Err(mobile_compat::FileSendError::Failed(error)) => {
            write_out_cstr(error_out, &error);
            -1
        }
        Err(mobile_compat::FileSendError::SaveUnconfirmed) => {
            write_out_cstr(
                error_out,
                "The host did not confirm saving. Check its Downloads folder before retrying.",
            );
            -2
        }
    }
}
