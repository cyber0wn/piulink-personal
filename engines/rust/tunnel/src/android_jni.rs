use crate::{updates, Config, InputConfig, Role, TunnelSession};
use jni::{
    objects::{JClass, JString},
    sys::{jboolean, jint, jlong, jstring, JNI_FALSE, JNI_TRUE},
    JNIEnv,
};
use std::{
    ffi::c_int,
    io, ptr,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

pub fn bind_android_socket(network: u64, fd: c_int) -> io::Result<()> {
    if network == 0 {
        return Ok(());
    }
    type SetSockNetworkFn = unsafe extern "C" fn(u64, c_int) -> c_int;
    static FN_PTR: std::sync::OnceLock<Option<SetSockNetworkFn>> = std::sync::OnceLock::new();
    let func = *FN_PTR.get_or_init(|| unsafe {
        let mut sym = libc::dlsym(libc::RTLD_DEFAULT, c"android_setsocknetwork".as_ptr());
        if sym.is_null() {
            let handle = libc::dlopen(
                c"libandroid.so".as_ptr(),
                libc::RTLD_LAZY | libc::RTLD_LOCAL,
            );
            if !handle.is_null() {
                sym = libc::dlsym(handle, c"android_setsocknetwork".as_ptr());
            }
        }
        if sym.is_null() {
            None
        } else {
            Some(std::mem::transmute::<*mut libc::c_void, SetSockNetworkFn>(
                sym,
            ))
        }
    });
    let Some(f) = func else {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "android_setsocknetwork unavailable",
        ));
    };
    let rc = unsafe { f(network, fd) };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn jstr(env: &mut JNIEnv<'_>, s: &JString<'_>) -> Result<String, String> {
    env.get_string(s)
        .map(Into::into)
        .map_err(|e| format!("invalid JNI string: {e}"))
}

fn throw_io(env: &mut JNIEnv<'_>, msg: &str) {
    let _ = env.throw_new("java/io/IOException", msg);
}

#[no_mangle]
pub extern "system" fn pl_android_tunnel_cancel_create(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
) -> jlong {
    Arc::into_raw(Arc::new(AtomicBool::new(false))) as jlong
}

#[no_mangle]
pub unsafe extern "system" fn pl_android_tunnel_cancel_signal(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    cancel_handle: jlong,
) {
    if cancel_handle != 0 {
        (&*(cancel_handle as *const AtomicBool)).store(true, Ordering::Release);
    }
}

#[no_mangle]
pub unsafe extern "system" fn pl_android_tunnel_cancel_destroy(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    cancel_handle: jlong,
) {
    if cancel_handle != 0 {
        drop(Arc::from_raw(cancel_handle as *const AtomicBool));
    }
}

fn clone_cancel_token(cancel_handle: jlong) -> Option<Arc<AtomicBool>> {
    if cancel_handle == 0 {
        return None;
    }
    unsafe {
        let ptr = cancel_handle as *const AtomicBool;
        Arc::increment_strong_count(ptr);
        Some(Arc::from_raw(ptr))
    }
}

#[no_mangle]
pub extern "system" fn pl_android_tunnel_start<'local>(
    env: JNIEnv<'local>,
    class: JClass<'local>,
    config_json: JString<'local>,
) -> jlong {
    pl_android_tunnel_start_cancellable(env, class, config_json, 0)
}

#[no_mangle]
pub extern "system" fn pl_android_tunnel_start_cancellable<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    config_json: JString<'local>,
    cancel_handle: jlong,
) -> jlong {
    let Ok(raw) = jstr(&mut env, &config_json) else {
        throw_io(&mut env, "invalid PiuLink tunnel configuration");
        return 0;
    };
    let Ok(input) = serde_json::from_str::<InputConfig>(&raw) else {
        throw_io(&mut env, "invalid PiuLink tunnel configuration");
        return 0;
    };
    let ephemeral = input.role == Role::Source;
    let cfg = Config::from_input(input, ephemeral, 0);
    let cancel = clone_cancel_token(cancel_handle);
    match TunnelSession::start(cfg, cancel.as_deref()) {
        Ok(session) => Box::into_raw(Box::new(session)) as jlong,
        Err(err) => {
            throw_io(&mut env, &err);
            0
        }
    }
}

#[no_mangle]
pub extern "system" fn pl_android_tunnel_start_on_network<'local>(
    env: JNIEnv<'local>,
    class: JClass<'local>,
    config_json: JString<'local>,
    iface_name: JString<'local>,
    network_handle: jlong,
) -> jlong {
    pl_android_tunnel_start_on_network_cancellable(
        env,
        class,
        config_json,
        iface_name,
        network_handle,
        0,
    )
}

#[no_mangle]
pub extern "system" fn pl_android_tunnel_start_on_network_cancellable<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    config_json: JString<'local>,
    iface_name: JString<'local>,
    network_handle: jlong,
    cancel_handle: jlong,
) -> jlong {
    let (Ok(raw), Ok(iface)) = (jstr(&mut env, &config_json), jstr(&mut env, &iface_name)) else {
        throw_io(&mut env, "invalid PiuLink tunnel configuration");
        return 0;
    };
    if iface.is_empty() || network_handle == 0 {
        throw_io(&mut env, "missing direct network");
        return 0;
    }
    let Ok(input) = serde_json::from_str::<InputConfig>(&raw) else {
        throw_io(&mut env, "invalid PiuLink tunnel configuration");
        return 0;
    };
    let ephemeral = input.role == Role::Source;
    let cfg = Config::from_input(input, ephemeral, 0);
    let handle_u64 = network_handle as u64;
    let binder: Arc<crate::SocketBinder> =
        Arc::new(move |fd: i32| bind_android_socket(handle_u64, fd as c_int));
    let cancel = clone_cancel_token(cancel_handle);
    match TunnelSession::start_on_network(cfg, &iface, binder, cancel.as_deref()) {
        Ok(session) => Box::into_raw(Box::new(session)) as jlong,
        Err(err) => {
            throw_io(&mut env, &err);
            0
        }
    }
}

#[no_mangle]
pub unsafe extern "system" fn pl_android_tunnel_alive(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    handle: jlong,
) -> jboolean {
    if handle == 0 {
        return JNI_FALSE;
    }
    let session = &*(handle as *const TunnelSession);
    if session.alive() {
        JNI_TRUE
    } else {
        JNI_FALSE
    }
}

#[no_mangle]
pub unsafe extern "system" fn pl_android_tunnel_file_transfer_local_port(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    handle: jlong,
) -> jint {
    if handle == 0 {
        return 0;
    }
    let session = &*(handle as *const TunnelSession);
    session.file_transfer_local_port() as jint
}

#[no_mangle]
pub unsafe extern "system" fn pl_android_tunnel_peer_address<'local>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jstring {
    let text = if handle == 0 {
        ""
    } else {
        (&*(handle as *const TunnelSession)).peer_address()
    };
    env.new_string(text)
        .map(|s| s.into_raw())
        .unwrap_or(ptr::null_mut())
}

#[no_mangle]
pub unsafe extern "system" fn pl_android_tunnel_stats_json<'local>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jstring {
    let json = if handle == 0 {
        "{}".to_owned()
    } else {
        let session = &*(handle as *const TunnelSession);
        serde_json::to_string(&session.stats()).unwrap_or_else(|_| "{}".into())
    };
    env.new_string(json)
        .map(|s| s.into_raw())
        .unwrap_or(ptr::null_mut())
}

#[no_mangle]
pub unsafe extern "system" fn pl_android_tunnel_destroy(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    handle: jlong,
) {
    if handle != 0 {
        let session = Box::from_raw(handle as *mut TunnelSession);
        session.stop();
    }
}

#[no_mangle]
pub extern "system" fn pl_android_tunnel_check_update<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    channel: JString<'local>,
    installed: JString<'local>,
) -> jstring {
    let (Ok(ch), Ok(inst)) = (jstr(&mut env, &channel), jstr(&mut env, &installed)) else {
        throw_io(&mut env, "invalid update parameters");
        return ptr::null_mut();
    };
    match updates::check(&ch, &inst) {
        Ok(rel) => {
            let json = serde_json::to_string(&rel).unwrap_or_else(|_| "null".into());
            env.new_string(json)
                .map(|s| s.into_raw())
                .unwrap_or(ptr::null_mut())
        }
        Err(err) => {
            throw_io(&mut env, &err);
            ptr::null_mut()
        }
    }
}

#[no_mangle]
pub extern "system" fn pl_android_tunnel_prepare_confirmed_update<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    channel: JString<'local>,
    installed: JString<'local>,
    cache: JString<'local>,
    seed: JString<'local>,
    version: JString<'local>,
    sha256: JString<'local>,
) -> jstring {
    let (Ok(ch), Ok(inst), Ok(ca), Ok(se), Ok(ver), Ok(sha)) = (
        jstr(&mut env, &channel),
        jstr(&mut env, &installed),
        jstr(&mut env, &cache),
        jstr(&mut env, &seed),
        jstr(&mut env, &version),
        jstr(&mut env, &sha256),
    ) else {
        throw_io(&mut env, "invalid update parameters");
        return ptr::null_mut();
    };
    match updates::prepare_confirmed(&ch, &inst, &ca, &se, &ver, &sha) {
        Ok(res) => {
            let json = serde_json::to_string(&res).unwrap_or_default();
            env.new_string(json)
                .map(|s| s.into_raw())
                .unwrap_or(ptr::null_mut())
        }
        Err(err) => {
            throw_io(&mut env, &err);
            ptr::null_mut()
        }
    }
}
