use std::ffi::{c_void, CString};
use std::ptr;

use jni::{
    objects::{
        JByteArray, JByteBuffer, JClass, JIntArray, JLongArray, JMethodID, JObject, JObjectArray,
        JString, JValue,
    },
    signature::{Primitive, ReturnType},
    sys::{jboolean, jbyte, jfloat, jint, jlong, jshort, JNI_FALSE, JNI_TRUE},
    JNIEnv,
};
use zeroize::Zeroize;

use crate::{bridge, net_utils, session};

fn jstr_opt(env: &mut JNIEnv<'_>, s: &JString<'_>) -> Option<String> {
    if s.is_null() {
        return None;
    }
    env.get_string(s).ok().map(Into::into)
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_init<'local>(
    mut env: JNIEnv<'local>,
    clazz: JClass<'local>,
) {
    bridge::init_bridge(&mut env, &clazz);
}

#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_startConnection<'local>(
    mut env: JNIEnv<'local>,
    _clazz: JClass<'local>,
    address: JString<'local>,
    app_version: JString<'local>,
    _gfe_version: JString<'local>,
    rtsp_session_url: JString<'local>,
    server_codec_mode_support: jint,
    width: jint,
    height: jint,
    fps: jint,
    bitrate: jint,
    packet_size: jint,
    streaming_remotely: jint,
    audio_configuration: jint,
    supported_video_formats: jint,
    client_refresh_rate_x100: jint,
    ri_aes_key: JByteArray<'local>,
    ri_aes_iv: JByteArray<'local>,
    video_capabilities: jint,
    color_space: jint,
    color_range: jint,
) -> jint {
    let Some(addr) = jstr_opt(&mut env, &address) else {
        return -1;
    };
    let Some(ver) = jstr_opt(&mut env, &app_version) else {
        return -1;
    };
    let rtsp_url = jstr_opt(&mut env, &rtsp_session_url);

    let Ok(key_vec) = env.convert_byte_array(&ri_aes_key) else {
        return -1;
    };
    let Ok(iv_vec) = env.convert_byte_array(&ri_aes_iv) else {
        return -1;
    };
    if key_vec.len() < 16 || iv_vec.len() < 4 {
        return -1;
    }
    let mut key = [0u8; 16];
    key.copy_from_slice(&key_vec[..16]);
    let key_id = u32::from_be_bytes([iv_vec[0], iv_vec[1], iv_vec[2], iv_vec[3]]);

    session::start_connection(session::StartParams {
        address: addr,
        app_version: ver,
        rtsp_session_url: rtsp_url,
        server_codec_modes: server_codec_mode_support as u32,
        width,
        height,
        fps,
        bitrate_kbps: bitrate,
        packet_size,
        streaming_remotely,
        audio_configuration,
        supported_video_formats: supported_video_formats as u32,
        client_refresh_rate_x100,
        ri_aes_key: key,
        ri_key_id: key_id,
        video_capabilities,
        color_space,
        color_range,
    })
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_stopConnection(
    _env: JNIEnv<'_>,
    _clazz: JClass<'_>,
) {
    session::stop_connection();
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_interruptConnection(
    _env: JNIEnv<'_>,
    _clazz: JClass<'_>,
) {
    session::interrupt_connection();
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_setNetworkHandle(
    _env: JNIEnv<'_>,
    _clazz: JClass<'_>,
    network_handle: jlong,
) {
    session::set_network_handle(network_handle as u64);
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_sendMouseMove(
    _env: JNIEnv<'_>,
    _clazz: JClass<'_>,
    dx: jshort,
    dy: jshort,
) {
    session::send_mouse_move(dx, dy);
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_sendMousePosition(
    _env: JNIEnv<'_>,
    _clazz: JClass<'_>,
    x: jshort,
    y: jshort,
    ref_w: jshort,
    ref_h: jshort,
) {
    session::send_mouse_position(x, y, ref_w, ref_h);
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_sendMouseMoveAsMousePosition(
    _env: JNIEnv<'_>,
    _clazz: JClass<'_>,
    dx: jshort,
    dy: jshort,
    ref_w: jshort,
    ref_h: jshort,
) {
    session::send_mouse_move_as_position(dx, dy, ref_w, ref_h);
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_sendMouseButton(
    _env: JNIEnv<'_>,
    _clazz: JClass<'_>,
    button_event: jbyte,
    mouse_button: jbyte,
) {
    session::send_mouse_button(button_event, mouse_button);
}

#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_sendMultiControllerInput(
    _env: JNIEnv<'_>,
    _clazz: JClass<'_>,
    controller_number: jshort,
    active_gamepad_mask: jshort,
    button_flags: jint,
    left_trigger: jbyte,
    right_trigger: jbyte,
    left_stick_x: jshort,
    left_stick_y: jshort,
    right_stick_x: jshort,
    right_stick_y: jshort,
) {
    session::send_multi_controller(
        controller_number,
        active_gamepad_mask,
        button_flags,
        left_trigger as u8,
        right_trigger as u8,
        left_stick_x,
        left_stick_y,
        right_stick_x,
        right_stick_y,
    );
}

#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_sendTouchEvent(
    _env: JNIEnv<'_>,
    _clazz: JClass<'_>,
    event_type: jbyte,
    pointer_id: jint,
    x: jfloat,
    y: jfloat,
    pressure: jfloat,
    contact_major: jfloat,
    contact_minor: jfloat,
    rotation: jshort,
) -> jint {
    session::send_touch_event(
        event_type as u8,
        pointer_id as u32,
        x,
        y,
        pressure,
        contact_major,
        contact_minor,
        rotation as u16,
    )
}

#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_sendPenEvent(
    _env: JNIEnv<'_>,
    _clazz: JClass<'_>,
    event_type: jbyte,
    tool_type: jbyte,
    pen_buttons: jbyte,
    x: jfloat,
    y: jfloat,
    pressure: jfloat,
    contact_major: jfloat,
    contact_minor: jfloat,
    rotation: jshort,
    tilt: jbyte,
) -> jint {
    session::send_pen_event(
        event_type as u8,
        tool_type as u8,
        pen_buttons as u8,
        x,
        y,
        pressure,
        contact_major,
        contact_minor,
        rotation as u16,
        tilt as u8,
    )
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_sendControllerArrivalEvent(
    _env: JNIEnv<'_>,
    _clazz: JClass<'_>,
    controller_number: jbyte,
    active_gamepad_mask: jshort,
    ctype: jbyte,
    supported_button_flags: jint,
    capabilities: jshort,
) -> jint {
    session::send_controller_arrival(
        controller_number as u8,
        active_gamepad_mask as u16,
        ctype as u8,
        supported_button_flags as u32,
        capabilities as u16,
    )
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_sendControllerTouchEvent(
    _env: JNIEnv<'_>,
    _clazz: JClass<'_>,
    controller_number: jbyte,
    event_type: jbyte,
    pointer_id: jint,
    x: jfloat,
    y: jfloat,
    pressure: jfloat,
) -> jint {
    session::send_controller_touch(
        controller_number as u8,
        event_type as u8,
        pointer_id as u32,
        x,
        y,
        pressure,
    )
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_sendControllerMotionEvent(
    _env: JNIEnv<'_>,
    _clazz: JClass<'_>,
    controller_number: jbyte,
    motion_type: jbyte,
    x: jfloat,
    y: jfloat,
    z: jfloat,
) -> jint {
    session::send_controller_motion(controller_number as u8, motion_type as u8, x, y, z)
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_sendControllerBatteryEvent(
    _env: JNIEnv<'_>,
    _clazz: JClass<'_>,
    controller_number: jbyte,
    battery_state: jbyte,
    battery_percentage: jbyte,
) -> jint {
    session::send_controller_battery(
        controller_number as u8,
        battery_state as u8,
        battery_percentage as u8,
    )
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_sendKeyboardInput(
    _env: JNIEnv<'_>,
    _clazz: JClass<'_>,
    key_map: jshort,
    key_direction: jbyte,
    modifier: jbyte,
    flags: jbyte,
) {
    session::send_keyboard_input(key_map, key_direction, modifier, flags);
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_sendMouseHighResScroll(
    _env: JNIEnv<'_>,
    _clazz: JClass<'_>,
    scroll_amount: jshort,
) {
    session::send_high_res_scroll(scroll_amount);
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_sendMouseHighResHScroll(
    _env: JNIEnv<'_>,
    _clazz: JClass<'_>,
    scroll_amount: jshort,
) {
    session::send_high_res_hscroll(scroll_amount);
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_sendUtf8TextBytes<'local>(
    env: JNIEnv<'local>,
    _clazz: JClass<'local>,
    text: JByteArray<'local>,
) {
    if text.is_null() {
        return;
    }
    if let Ok(bytes) = env.convert_byte_array(&text) {
        session::send_utf8_text(&bytes);
    }
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_sendPiuLinkControl(
    _env: JNIEnv<'_>,
    _clazz: JClass<'_>,
    op: jint,
    value: jint,
) -> jint {
    session::send_piulink_control(op, value)
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_getPiuLinkAck(
    _env: JNIEnv<'_>,
    _clazz: JClass<'_>,
    op: jint,
) -> jint {
    session::get_piulink_ack(op)
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_getStageName<'local>(
    env: JNIEnv<'local>,
    _clazz: JClass<'local>,
    stage: jint,
) -> JString<'local> {
    env.new_string(net_utils::stage_name(stage))
        .unwrap_or_default()
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_findExternalAddressIP4<'local>(
    mut env: JNIEnv<'local>,
    _clazz: JClass<'local>,
    stun_host: JString<'local>,
    stun_port: jint,
) -> JString<'local> {
    let Some(host) = jstr_opt(&mut env, &stun_host) else {
        return JObject::null().into();
    };
    match net_utils::find_external_address_ip4(&host, stun_port as u16, session::network_handle()) {
        Some(ip) => env.new_string(ip.to_string()).unwrap_or_default(),
        None => JObject::null().into(),
    }
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_getPendingAudioDuration(
    _env: JNIEnv<'_>,
    _clazz: JClass<'_>,
) -> jint {
    0
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_readVideoFrameProgress(
    env: JNIEnv<'_>,
    _clazz: JClass<'_>,
    counts: JLongArray<'_>,
) -> jboolean {
    let Some((observed, complete)) = session::video_frame_progress() else {
        return JNI_FALSE;
    };
    if env.get_array_length(&counts).ok() != Some(2) {
        return JNI_FALSE;
    }
    if env.set_long_array_region(&counts, 0, &[observed as jlong, complete as jlong]).is_ok() {
        JNI_TRUE
    } else {
        JNI_FALSE
    }
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_getPendingVideoFrames(
    _env: JNIEnv<'_>,
    _clazz: JClass<'_>,
) -> jint {
    0
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_testClientConnectivity<'local>(
    mut env: JNIEnv<'local>,
    _clazz: JClass<'local>,
    test_server: JString<'local>,
    reference_port: jint,
    test_flags: jint,
) -> jint {
    let Some(host) = jstr_opt(&mut env, &test_server) else {
        return net_utils::ML_TEST_RESULT_INCONCLUSIVE as jint;
    };
    net_utils::test_client_connectivity(&host, reference_port as u16, test_flags as u32) as jint
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_getPortFlagsFromStage(
    _env: JNIEnv<'_>,
    _clazz: JClass<'_>,
    stage: jint,
) -> jint {
    net_utils::port_flags_from_stage(stage) as jint
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_getPortFlagsFromTerminationErrorCode(
    _env: JNIEnv<'_>,
    _clazz: JClass<'_>,
    error_code: jint,
) -> jint {
    net_utils::port_flags_from_termination_error(error_code) as jint
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_stringifyPortFlags<'local>(
    mut env: JNIEnv<'local>,
    _clazz: JClass<'local>,
    port_flags: jint,
    separator: JString<'local>,
) -> JString<'local> {
    let sep = jstr_opt(&mut env, &separator).unwrap_or_default();
    let out = net_utils::stringify_port_flags(port_flags as u32, &sep);
    env.new_string(out).unwrap_or_default()
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_getEstimatedRttInfo(
    _env: JNIEnv<'_>,
    _clazz: JClass<'_>,
) -> jlong {
    session::estimated_rtt_info()
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_getLaunchUrlQueryParameters<'local>(
    env: JNIEnv<'local>,
    _clazz: JClass<'local>,
) -> JString<'local> {
    env.new_string("&corever=1").unwrap_or_default()
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_guessControllerType(
    _env: JNIEnv<'_>,
    _clazz: JClass<'_>,
    vendor_id: jint,
    product_id: jint,
) -> jbyte {
    net_utils::guess_controller_type(vendor_id as u16, product_id as u16)
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_guessControllerHasPaddles(
    _env: JNIEnv<'_>,
    _clazz: JClass<'_>,
    vendor_id: jint,
    product_id: jint,
) -> jboolean {
    if net_utils::guess_controller_has_paddles(vendor_id as u16, product_id as u16) {
        JNI_TRUE
    } else {
        JNI_FALSE
    }
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_guessControllerHasShareButton(
    _env: JNIEnv<'_>,
    _clazz: JClass<'_>,
    vendor_id: jint,
    product_id: jint,
) -> jboolean {
    if net_utils::guess_controller_has_share_button(vendor_id as u16, product_id as u16) {
        JNI_TRUE
    } else {
        JNI_FALSE
    }
}

// === Rust-native MoonBridge UI / Viewport / Bitrate / Pairing / MediaCodec Helpers ===

#[no_mangle]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_rustViewportSize(
    _env: JNIEnv<'_>,
    _clazz: JClass<'_>,
) -> jint {
    piulink_wire::android_viewport::pl_android_viewport_size() as jint
}

#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_rustViewportUpdate<'local>(
    env: JNIEnv<'local>,
    _clazz: JClass<'local>,
    state: JByteBuffer<'local>,
    operation: jint,
    a: jfloat,
    b: jfloat,
    c: jfloat,
    d: jfloat,
    e: jfloat,
    f: jfloat,
    flag: jboolean,
) -> jboolean {
    let Ok(cap) = env.get_direct_buffer_capacity(&state) else {
        return JNI_FALSE;
    };
    if cap != piulink_wire::android_viewport::pl_android_viewport_size() {
        return JNI_FALSE;
    }
    let Ok(addr) = env.get_direct_buffer_address(&state) else {
        return JNI_FALSE;
    };
    let values = [a, b, c, d, e, f];
    let ok = unsafe {
        piulink_wire::android_viewport::pl_android_viewport_update(
            addr.cast(),
            cap,
            operation,
            &values,
            flag == JNI_TRUE,
        )
    };
    if ok { JNI_TRUE } else { JNI_FALSE }
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_rustViewportApproach(
    _env: JNIEnv<'_>,
    _clazz: JClass<'_>,
    shown: jfloat,
    target: jfloat,
    elapsed: jfloat,
    response: jfloat,
) -> jfloat {
    piulink_wire::android_viewport::pl_android_viewport_approach(shown, target, elapsed, response)
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_rustPinchClassify(
    _env: JNIEnv<'_>,
    _clazz: JClass<'_>,
    change: jfloat,
    travel: f64,
    slop: jint,
) -> jint {
    piulink_wire::android_viewport::pl_android_pinch_classify(change, travel, slop)
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_rustCrashFrames<'local>(
    env: JNIEnv<'local>,
    _clazz: JClass<'local>,
    tombstone: JByteArray<'local>,
) -> JLongArray<'local> {
    if tombstone.is_null() {
        return JObject::null().into();
    }
    let Ok(len) = env.get_array_length(&tombstone) else {
        return JObject::null().into();
    };
    if len > 2 * 1024 * 1024 {
        return env.new_long_array(0).unwrap_or_default();
    }
    let Ok(data) = env.convert_byte_array(&tombstone) else {
        return JObject::null().into();
    };
    let mut frames = [0u64; 16];
    let count = unsafe {
        piulink_wire::android_crash_frames::pl_android_crash_frames(
            data.as_ptr(),
            data.len(),
            &mut frames,
        )
    };
    let Ok(arr) = env.new_long_array(count) else {
        return JObject::null().into();
    };
    if count > 0 {
        let mut vals = [0i64; 16];
        for i in 0..(count as usize) {
            vals[i] = frames[i] as i64;
        }
        let _ = env.set_long_array_region(&arr, 0, &vals[..count as usize]);
    }
    arr
}

#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_rustDisplayRouteAction(
    _env: JNIEnv<'_>,
    _clazz: JClass<'_>,
    virtual_target: jboolean,
    captured: jboolean,
    exclusive: jboolean,
    super_screen_profile: jboolean,
    active: jboolean,
    live_supported: jboolean,
    protected_session: jboolean,
) -> jint {
    piulink_wire::android_display_routes::pl_android_display_route_action(
        virtual_target == JNI_TRUE,
        captured == JNI_TRUE,
        exclusive == JNI_TRUE,
        super_screen_profile == JNI_TRUE,
        active == JNI_TRUE,
        live_supported == JNI_TRUE,
        protected_session == JNI_TRUE,
    )
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_rustStreamModeChoices<'local>(
    env: JNIEnv<'local>,
    _clazz: JClass<'local>,
    width: jint,
    height: jint,
    fps: jint,
    frame_rates: jboolean,
) -> JIntArray<'local> {
    let mut modes = [piulink_wire::android_stream_settings::StreamMode {
        width: 0,
        height: 0,
        fps: 0,
    }; 12];
    let count = unsafe {
        piulink_wire::android_stream_settings::pl_android_stream_mode_choices(
            width,
            height,
            fps,
            frame_rates == JNI_TRUE,
            &mut modes,
        )
    } as usize;
    let Ok(arr) = env.new_int_array((count * 3) as i32) else {
        return JObject::null().into();
    };
    if count > 0 {
        let mut flat = [0i32; 36];
        for i in 0..count {
            flat[i * 3] = modes[i].width;
            flat[i * 3 + 1] = modes[i].height;
            flat[i * 3 + 2] = modes[i].fps;
        }
        let _ = env.set_int_array_region(&arr, 0, &flat[..count * 3]);
    }
    arr
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_rustStreamBitrateStatus(
    _env: JNIEnv<'_>,
    _clazz: JClass<'_>,
    target: jint,
    ack: jint,
    elapsed_ms: jlong,
) -> jint {
    piulink_wire::android_stream_settings::pl_android_stream_bitrate_status(target, ack, elapsed_ms)
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_rustDecoderRecovery(
    _env: JNIEnv<'_>,
    _clazz: JClass<'_>,
    current: jint,
    exception_kind: jint,
) -> jint {
    piulink_wire::android_decoder_recovery::pl_android_decoder_recovery_merge(current, exception_kind)
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_rustAutoBitrateFeedbackInit<'local>(
    env: JNIEnv<'local>,
    _clazz: JClass<'local>,
    state: JByteArray<'local>,
    vpn: jboolean,
    startup: jint,
    bandwidth: jint,
    hold: jboolean,
) -> jboolean {
    if state.is_null() || env.get_array_length(&state).unwrap_or(0) != 88 {
        return JNI_FALSE;
    }
    let mut bytes = [0u8; 88];
    let ok = unsafe {
        piulink_wire::pl_android_auto_bitrate_feedback_init(
            bytes.as_mut_ptr(),
            88,
            vpn == JNI_TRUE,
            startup,
            bandwidth,
            hold == JNI_TRUE,
        )
    };
    if ok {
        let i8_slice = unsafe { std::slice::from_raw_parts(bytes.as_ptr() as *const i8, 88) };
        let _ = env.set_byte_array_region(&state, 0, i8_slice);
        JNI_TRUE
    } else {
        JNI_FALSE
    }
}

#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_rustAutoBitrateFeedbackStep<'local>(
    env: JNIEnv<'local>,
    _clazz: JClass<'local>,
    state: JByteArray<'local>,
    applied: jint,
    received: jint,
    lost: jint,
    frames: jint,
    rtt: jint,
    now: jlong,
) -> jint {
    if state.is_null() || env.get_array_length(&state).unwrap_or(0) != 88 {
        return 0;
    }
    let mut bytes = [0i8; 88];
    if env.get_byte_array_region(&state, 0, &mut bytes).is_err() {
        return 0;
    }
    let u8_ptr = bytes.as_mut_ptr() as *mut u8;
    let target = unsafe {
        piulink_wire::pl_android_auto_bitrate_feedback_step(
            u8_ptr, 88, applied, received, lost, frames, rtt, now,
        )
    };
    let _ = env.set_byte_array_region(&state, 0, &bytes);
    target
}

#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_rustAutoBitrateStartup(
    _env: JNIEnv<'_>,
    _clazz: JClass<'_>,
    route: jint,
    width: jint,
    height: jint,
    fps: jint,
    downstream_kbps: jint,
    save_data: jboolean,
    tuning: jint,
    vpn_invite: jboolean,
) -> jlong {
    piulink_wire::pl_android_auto_bitrate_startup(
        route,
        width,
        height,
        fps,
        downstream_kbps,
        save_data == JNI_TRUE,
        tuning,
        vpn_invite == JNI_TRUE,
    ) as jlong
}

struct CodecJniCtx<'a, 'local> {
    env: &'a mut JNIEnv<'local>,
    backend: &'a JObject<'local>,
    method: JMethodID,
}

extern "C" fn codec_step_trampoline(opaque: *mut c_void, step: i32, value: i32) -> i32 {
    let ctx = unsafe { &mut *(opaque as *mut CodecJniCtx<'_, '_>) };
    let res = unsafe {
        ctx.env.call_method_unchecked(
            ctx.backend,
            ctx.method,
            ReturnType::Primitive(Primitive::Int),
            &[JValue::Int(step).as_jni(), JValue::Int(value).as_jni()],
        )
    };
    if ctx.env.exception_check().unwrap_or(false) {
        return i32::MIN;
    }
    res.and_then(|v| v.i()).unwrap_or(i32::MIN)
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_rustCodec<'local>(
    mut env: JNIEnv<'local>,
    _clazz: JClass<'local>,
    kind: jint,
    arg: jint,
    option: jboolean,
    backend: JObject<'local>,
) -> jint {
    let method = bridge::cache()
        .and_then(|c| c.codec_step)
        .or_else(|| {
            let cls = env.get_object_class(&backend).ok()?;
            env.get_method_id(&cls, "step", "(II)I").ok()
        });
    let Some(method) = method else {
        return i32::MIN;
    };
    let mut ctx = CodecJniCtx {
        env: &mut env,
        backend: &backend,
        method,
    };
    unsafe {
        piulink_wire::decoder::pl_codec_run(
            kind,
            arg,
            option == JNI_TRUE,
            (&mut ctx as *mut CodecJniCtx<'_, '_>).cast(),
            codec_step_trampoline,
        )
    }
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_rustBalancedFrame<'local>(
    env: JNIEnv<'local>,
    _clazz: JClass<'local>,
    memory: JByteBuffer<'local>,
    op: jint,
    index: jint,
    now: jlong,
    last: jlong,
    fps: jint,
) -> jint {
    let expected = std::mem::size_of::<piulink_wire::display_queue::DisplayQueue>();
    if env.get_direct_buffer_capacity(&memory).unwrap_or(0) != expected {
        return -1;
    }
    let Ok(addr) = env.get_direct_buffer_address(&memory) else {
        return -1;
    };
    let queue = unsafe { &mut *(addr as *mut piulink_wire::display_queue::DisplayQueue) };
    piulink_wire::display_queue::pl_balanced_frame(queue, op, index, now, last, fps)
}

struct PresentJniCtx<'a, 'local> {
    env: &'a mut JNIEnv<'local>,
    codec: &'a JObject<'local>,
    info: &'a JObject<'local>,
    dequeue: JMethodID,
    discard: JMethodID,
    present: JMethodID,
    pts_field: jni::objects::JFieldID,
    pts: i64,
}

extern "C" fn present_next_trampoline(opaque: *mut c_void) -> i32 {
    let ctx = unsafe { &mut *(opaque as *mut PresentJniCtx<'_, '_>) };
    let res = unsafe {
        ctx.env.call_method_unchecked(
            ctx.codec,
            ctx.dequeue,
            ReturnType::Primitive(Primitive::Int),
            &[
                JValue::Object(ctx.info).as_jni(),
                JValue::Long(0).as_jni(),
            ],
        )
    };
    if ctx.env.exception_check().unwrap_or(false) {
        return i32::MIN;
    }
    let idx = res.and_then(|v| v.i()).unwrap_or(i32::MIN);
    if idx >= 0 {
        if let Ok(val) = ctx.env.get_field_unchecked(ctx.info, ctx.pts_field, ReturnType::Primitive(Primitive::Long)) {
            if let Ok(p) = val.j() {
                ctx.pts = p;
            }
        }
    }
    idx
}

extern "C" fn present_release_trampoline(opaque: *mut c_void, index: i32, mode: i32) -> bool {
    let ctx = unsafe { &mut *(opaque as *mut PresentJniCtx<'_, '_>) };
    if mode == 0 {
        let _ = unsafe {
            ctx.env.call_method_unchecked(
                ctx.codec,
                ctx.discard,
                ReturnType::Primitive(Primitive::Void),
                &[
                    JValue::Int(index).as_jni(),
                    JValue::Bool(JNI_FALSE).as_jni(),
                ],
            )
        };
    } else {
        #[allow(unused_mut)]
        let mut ts_ns = 0i64;
        if mode == 2 {
            #[cfg(unix)]
            unsafe {
                let mut ts: libc::timespec = std::mem::zeroed();
                if libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) == 0 {
                    ts_ns = (ts.tv_sec as i64) * 1_000_000_000 + (ts.tv_nsec as i64);
                }
            }
        }
        let _ = unsafe {
            ctx.env.call_method_unchecked(
                ctx.codec,
                ctx.present,
                ReturnType::Primitive(Primitive::Void),
                &[
                    JValue::Int(index).as_jni(),
                    JValue::Long(ts_ns).as_jni(),
                ],
            )
        };
    }
    !ctx.env.exception_check().unwrap_or(true)
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_nvstream_jni_MoonBridge_rustPresentLatest<'local>(
    mut env: JNIEnv<'local>,
    _clazz: JClass<'local>,
    codec: JObject<'local>,
    info: JObject<'local>,
    first: jint,
    keep: jboolean,
) -> jlong {
    let Some(c) = bridge::cache() else {
        return -1;
    };
    let (Some(dequeue), Some(discard), Some(present), Some(pts_field)) = (
        c.dequeue_output,
        c.discard_output,
        c.present_output,
        c.output_pts,
    ) else {
        return -1;
    };
    let initial_pts = env
        .get_field_unchecked(&info, pts_field, ReturnType::Primitive(Primitive::Long))
        .ok()
        .and_then(|v| v.j().ok())
        .unwrap_or(0);
    let mut ctx = PresentJniCtx {
        env: &mut env,
        codec: &codec,
        info: &info,
        dequeue,
        discard,
        present,
        pts_field,
        pts: initial_pts,
    };
    let ops = piulink_wire::display_queue::OutputOps {
        next: present_next_trampoline,
        release: present_release_trampoline,
    };
    let result = piulink_wire::display_queue::pl_present_latest(
        (&mut ctx as *mut PresentJniCtx<'_, '_>).cast(),
        first,
        keep == JNI_TRUE,
        &ops,
    );
    let new_pts = ctx.pts;
    if !env.exception_check().unwrap_or(true) {
        let _ = env.set_field_unchecked(&info, pts_field, JValue::Long(new_pts));
    }
    result
}

// === AndroidCryptoProvider JNI ===

#[no_mangle]
pub extern "system" fn Java_com_limelight_binding_crypto_AndroidCryptoProvider_nativeGenerateIdentity<'local>(
    mut env: JNIEnv<'local>,
    _clazz: JClass<'local>,
    not_before: JString<'local>,
    not_after: JString<'local>,
) -> JObjectArray<'local> {
    let Some(start_s) = jstr_opt(&mut env, &not_before) else {
        return JObject::null().into();
    };
    let Some(end_s) = jstr_opt(&mut env, &not_after) else {
        return JObject::null().into();
    };
    let (Ok(c_start), Ok(c_end)) = (CString::new(start_s), CString::new(end_s)) else {
        return JObject::null().into();
    };
    let mut bytes = piulink_wire::android_client_identity::IdentityBytes {
        pem: [0u8; 4096],
        pkcs8: [0u8; 4096],
        pem_len: 0,
        pkcs8_len: 0,
    };
    let ok = unsafe {
        piulink_wire::android_client_identity::pl_android_generate_client_identity(
            c_start.as_ptr(),
            c_end.as_ptr(),
            &mut bytes,
        )
    };
    let out = if ok {
        (|| {
            let byte_arr_cls = env.find_class("[B").ok()?;
            let pair = env
                .new_object_array(2, &byte_arr_cls, JObject::null())
                .ok()?;
            let pem_arr = env
                .byte_array_from_slice(&bytes.pem[..bytes.pem_len])
                .ok()?;
            let key_arr = env
                .byte_array_from_slice(&bytes.pkcs8[..bytes.pkcs8_len])
                .ok()?;
            env.set_object_array_element(&pair, 0, pem_arr).ok()?;
            env.set_object_array_element(&pair, 1, key_arr).ok()?;
            Some(pair)
        })()
    } else {
        None
    };
    bytes.pkcs8.zeroize();
    out.unwrap_or_else(|| JObject::null().into())
}

// === HostXml JNI ===

#[no_mangle]
pub extern "system" fn Java_com_limelight_nvstream_http_HostXml_nativeParse<'local>(
    env: JNIEnv<'local>,
    _clazz: JClass<'local>,
    xml: JByteArray<'local>,
    field: JByteArray<'local>,
) -> JByteArray<'local> {
    if xml.is_null() {
        return JObject::null().into();
    }
    let Ok(xml_bytes) = env.convert_byte_array(&xml) else {
        return JObject::null().into();
    };
    let field_bytes = if field.is_null() {
        Vec::new()
    } else {
        match env.convert_byte_array(&field) {
            Ok(b) => b,
            Err(_) => return JObject::null().into(),
        }
    };
    let res = unsafe {
        piulink_wire::android_host_xml::pl_android_parse_host_xml(
            xml_bytes.as_ptr(),
            xml_bytes.len(),
            if field.is_null() {
                ptr::null()
            } else {
                field_bytes.as_ptr()
            },
            field_bytes.len(),
        )
    };
    let slice = unsafe { std::slice::from_raw_parts(res.bytes, res.len) };
    let out = env.byte_array_from_slice(slice).unwrap_or_default();
    unsafe {
        piulink_wire::android_host_xml::pl_android_free_host_xml(res);
    }
    out
}

// === AndroidSessionDisplayPolicy JNI ===

#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_com_limelight_nvstream_jni_AndroidSessionDisplayPolicy_resolutions<'local>(
    env: JNIEnv<'local>,
    _clazz: JClass<'local>,
    desktop_width: jint,
    desktop_height: jint,
    desktop_hz: jint,
    video_width: jint,
    video_height: jint,
    candidates: JIntArray<'local>,
) -> JIntArray<'local> {
    let len = env.get_array_length(&candidates).unwrap_or(0) as usize;
    if len == 0 {
        let Ok(res) = env.new_int_array(1) else {
            return JObject::null().into();
        };
        let _ = env.set_int_array_region(&res, 0, &[-1]);
        return res;
    }
    let mut input = vec![0i32; len];
    if env.get_int_array_region(&candidates, 0, &mut input).is_err() {
        return JObject::null().into();
    }
    let count = len / 4;
    let mut output = vec![0i32; 1 + 2 * count];
    let written = unsafe {
        piulink_wire::android_display_routes::pl_android_resolution_choices(
            desktop_width,
            desktop_height,
            desktop_hz,
            video_width,
            video_height,
            input.as_ptr() as *const [i32; 4],
            count,
            output.as_mut_ptr(),
        )
    };
    let Ok(res) = env.new_int_array(written as i32) else {
        return JObject::null().into();
    };
    let _ = env.set_int_array_region(&res, 0, &output[..written]);
    res
}

// === RelativeTouchContext JNI ===

#[no_mangle]
pub extern "system" fn Java_com_limelight_binding_input_touch_RelativeTouchContext_nativeStateSize(
    _env: JNIEnv<'_>,
    _clazz: JClass<'_>,
) -> jint {
    piulink_wire::android_trackpad::pl_android_trackpad_state_size()
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_binding_input_touch_RelativeTouchContext_nativeInit<'local>(
    env: JNIEnv<'local>,
    _clazz: JClass<'local>,
    buffer: JByteBuffer<'local>,
    action_index: jint,
    ref_width: jint,
    ref_height: jint,
    touch_slop: jint,
) -> jboolean {
    let expected = piulink_wire::android_trackpad::pl_android_trackpad_state_size() as usize;
    if env.get_direct_buffer_capacity(&buffer).unwrap_or(0) != expected {
        return JNI_FALSE;
    }
    let Ok(addr) = env.get_direct_buffer_address(&buffer) else {
        return JNI_FALSE;
    };
    let ok = unsafe {
        piulink_wire::android_trackpad::pl_android_trackpad_init(
            addr.cast(),
            expected,
            action_index,
            ref_width,
            ref_height,
            touch_slop,
        )
    };
    if ok { JNI_TRUE } else { JNI_FALSE }
}

#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_com_limelight_binding_input_touch_RelativeTouchContext_nativeEvent<'local>(
    env: JNIEnv<'local>,
    _clazz: JClass<'local>,
    buffer: JByteBuffer<'local>,
    kind: jint,
    x: jint,
    y: jint,
    time: jlong,
    first_arg: jint,
    second_arg: jint,
    new_finger: jboolean,
) -> jboolean {
    let expected = piulink_wire::android_trackpad::pl_android_trackpad_state_size() as usize;
    if env.get_direct_buffer_capacity(&buffer).unwrap_or(0) != expected {
        return JNI_FALSE;
    }
    let Ok(addr) = env.get_direct_buffer_address(&buffer) else {
        return JNI_FALSE;
    };
    let ok = unsafe {
        piulink_wire::android_trackpad::pl_android_trackpad_event(
            addr.cast(),
            expected,
            kind,
            x,
            y,
            time,
            first_arg,
            second_arg,
            new_finger == JNI_TRUE,
        )
    };
    if ok { JNI_TRUE } else { JNI_FALSE }
}

#[cfg(target_os = "android")]
mod native_tunnel_jni {
    use jni::{
        objects::{JClass, JString},
        sys::{jboolean, jint, jlong, jstring},
        JNIEnv,
    };

    #[no_mangle]
    pub extern "system" fn Java_com_limelight_piulink_NativeTunnel_nativeCreateCancelToken(
        env: JNIEnv<'_>,
        class: JClass<'_>,
    ) -> jlong {
        piulink_tunnel::android_jni::pl_android_tunnel_cancel_create(env, class)
    }

    #[no_mangle]
    pub unsafe extern "system" fn Java_com_limelight_piulink_NativeTunnel_nativeSignalCancelToken(
        env: JNIEnv<'_>,
        class: JClass<'_>,
        cancel_handle: jlong,
    ) {
        piulink_tunnel::android_jni::pl_android_tunnel_cancel_signal(env, class, cancel_handle)
    }

    #[no_mangle]
    pub unsafe extern "system" fn Java_com_limelight_piulink_NativeTunnel_nativeDestroyCancelToken(
        env: JNIEnv<'_>,
        class: JClass<'_>,
        cancel_handle: jlong,
    ) {
        piulink_tunnel::android_jni::pl_android_tunnel_cancel_destroy(env, class, cancel_handle)
    }

    #[no_mangle]
    pub extern "system" fn Java_com_limelight_piulink_NativeTunnel_nativeStart<'local>(
        env: JNIEnv<'local>,
        class: JClass<'local>,
        config_json: JString<'local>,
        cancel_handle: jlong,
    ) -> jlong {
        piulink_tunnel::android_jni::pl_android_tunnel_start_cancellable(
            env,
            class,
            config_json,
            cancel_handle,
        )
    }

    #[no_mangle]
    pub extern "system" fn Java_com_limelight_piulink_NativeTunnel_nativeStartOnNetwork<'local>(
        env: JNIEnv<'local>,
        class: JClass<'local>,
        config_json: JString<'local>,
        iface_name: JString<'local>,
        network_handle: jlong,
        cancel_handle: jlong,
    ) -> jlong {
        piulink_tunnel::android_jni::pl_android_tunnel_start_on_network_cancellable(
            env,
            class,
            config_json,
            iface_name,
            network_handle,
            cancel_handle,
        )
    }

    #[no_mangle]
    pub unsafe extern "system" fn Java_com_limelight_piulink_NativeTunnel_nativeAlive(
        env: JNIEnv<'_>,
        class: JClass<'_>,
        handle: jlong,
    ) -> jboolean {
        piulink_tunnel::android_jni::pl_android_tunnel_alive(env, class, handle)
    }

    #[no_mangle]
    pub unsafe extern "system" fn Java_com_limelight_piulink_NativeTunnel_nativeFileTransferLocalPort(
        env: JNIEnv<'_>,
        class: JClass<'_>,
        handle: jlong,
    ) -> jint {
        piulink_tunnel::android_jni::pl_android_tunnel_file_transfer_local_port(env, class, handle)
    }

    #[no_mangle]
    pub unsafe extern "system" fn Java_com_limelight_piulink_NativeTunnel_nativePeerAddress<'local>(
        env: JNIEnv<'local>,
        class: JClass<'local>,
        handle: jlong,
    ) -> jstring {
        piulink_tunnel::android_jni::pl_android_tunnel_peer_address(env, class, handle)
    }

    #[no_mangle]
    pub unsafe extern "system" fn Java_com_limelight_piulink_NativeTunnel_nativeStatsJson<'local>(
        env: JNIEnv<'local>,
        class: JClass<'local>,
        handle: jlong,
    ) -> jstring {
        piulink_tunnel::android_jni::pl_android_tunnel_stats_json(env, class, handle)
    }

    #[no_mangle]
    pub unsafe extern "system" fn Java_com_limelight_piulink_NativeTunnel_nativeDestroy(
        env: JNIEnv<'_>,
        class: JClass<'_>,
        handle: jlong,
    ) {
        piulink_tunnel::android_jni::pl_android_tunnel_destroy(env, class, handle)
    }

    #[no_mangle]
    pub extern "system" fn Java_com_limelight_piulink_NativeTunnel_nativeCheckUpdate<'local>(
        env: JNIEnv<'local>,
        class: JClass<'local>,
        channel: JString<'local>,
        installed: JString<'local>,
    ) -> jstring {
        piulink_tunnel::android_jni::pl_android_tunnel_check_update(env, class, channel, installed)
    }

    #[no_mangle]
    #[allow(clippy::too_many_arguments)]
    pub extern "system" fn Java_com_limelight_piulink_NativeTunnel_nativePrepareConfirmedUpdate<'local>(
        env: JNIEnv<'local>,
        class: JClass<'local>,
        channel: JString<'local>,
        installed: JString<'local>,
        cache: JString<'local>,
        seed: JString<'local>,
        version: JString<'local>,
        sha256: JString<'local>,
    ) -> jstring {
        piulink_tunnel::android_jni::pl_android_tunnel_prepare_confirmed_update(
            env,
            class,
            channel,
            installed,
            cache,
            seed,
            version,
            sha256,
        )
    }
}
