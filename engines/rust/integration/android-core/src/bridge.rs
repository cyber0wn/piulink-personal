use std::sync::{Arc, OnceLock};

use jni::{
    objects::{GlobalRef, JByteArray, JClass, JFieldID, JMethodID, JShortArray, JStaticMethodID, JValue},
    signature::{Primitive, ReturnType},
    sys::{jboolean, jchar, jint, jlong, jshort, jvalue, JNI_TRUE},
    JNIEnv, JavaVM,
};
use piulink_client_engine::platform::{
    register_platform_bridge, AudioSink, ClientPlatformBridge, VideoSink,
};

pub struct BridgeCache {
    pub jvm: JavaVM,
    pub bridge_class: GlobalRef,
    pub dr_setup: JStaticMethodID,
    pub dr_start: JStaticMethodID,
    pub dr_stop: JStaticMethodID,
    pub dr_cleanup: JStaticMethodID,
    pub dr_submit: JStaticMethodID,
    pub ar_init: JStaticMethodID,
    pub ar_start: JStaticMethodID,
    pub ar_stop: JStaticMethodID,
    pub ar_cleanup: JStaticMethodID,
    pub ar_play: JStaticMethodID,
    pub cl_stage_starting: JStaticMethodID,
    pub cl_stage_complete: JStaticMethodID,
    pub cl_stage_failed: JStaticMethodID,
    pub cl_conn_started: JStaticMethodID,
    pub cl_conn_terminated: JStaticMethodID,
    pub cl_rumble: JStaticMethodID,
    pub cl_conn_status: JStaticMethodID,
    pub cl_set_hdr: JStaticMethodID,
    pub cl_rumble_triggers: JStaticMethodID,
    pub cl_motion_state: JStaticMethodID,
    pub cl_controller_led: JStaticMethodID,
    pub codec_step: Option<JMethodID>,
    pub dequeue_output: Option<JMethodID>,
    pub discard_output: Option<JMethodID>,
    pub present_output: Option<JMethodID>,
    pub output_pts: Option<JFieldID>,
}

unsafe impl Send for BridgeCache {}
unsafe impl Sync for BridgeCache {}

static BRIDGE: OnceLock<BridgeCache> = OnceLock::new();

pub struct AndroidPlatformBridge;

struct AndroidVideoSink {
    cache: &'static BridgeCache,
    jbuf: GlobalRef,
    cap: usize,
}

impl VideoSink for AndroidVideoSink {
    fn submit_decode_unit(
        &mut self,
        data: &[u8],
        unit_type: i32,
        frame_number: i32,
        frame_type: i32,
        host_latency_100us: u16,
        receive_time_ms: i64,
        enqueue_time_ms: i64,
    ) -> i32 {
        let Ok(mut env) = self.cache.jvm.attach_current_thread_as_daemon() else {
            return -1;
        };
        if data.len() > self.cap {
            let next_cap = data.len().next_power_of_two().max(512 * 1024);
            let Ok(nb) = env.new_byte_array(next_cap as i32) else {
                let _ = env.exception_clear();
                return -1;
            };
            let Ok(gref) = env.new_global_ref(nb) else {
                let _ = env.exception_clear();
                return -1;
            };
            self.jbuf = gref;
            self.cap = next_cap;
        }
        let arr: &JByteArray<'_> = self.jbuf.as_obj().into();
        dr_submit_decode_unit(
            &mut env,
            self.cache,
            arr,
            data,
            unit_type,
            frame_number,
            frame_type,
            host_latency_100us,
            receive_time_ms,
            enqueue_time_ms,
        )
    }
}

struct AndroidAudioSink {
    cache: &'static BridgeCache,
    jbuf: GlobalRef,
    len: usize,
}

impl AudioSink for AndroidAudioSink {
    fn play_sample(&mut self, pcm: &[i16]) {
        let Ok(mut env) = self.cache.jvm.attach_current_thread_as_daemon() else {
            return;
        };
        if pcm.len() != self.len {
            let Ok(nb) = env.new_short_array(pcm.len() as i32) else {
                let _ = env.exception_clear();
                return;
            };
            let Ok(gref) = env.new_global_ref(nb) else {
                let _ = env.exception_clear();
                return;
            };
            self.jbuf = gref;
            self.len = pcm.len();
        }
        let arr: &JShortArray<'_> = self.jbuf.as_obj().into();
        ar_play_sample(&mut env, self.cache, arr, pcm);
    }
}

impl ClientPlatformBridge for AndroidPlatformBridge {
    fn cl_stage_starting(&self, stage: i32) {
        cl_stage_starting(stage);
    }
    fn cl_stage_complete(&self, stage: i32) {
        cl_stage_complete(stage);
    }
    fn cl_stage_failed(&self, stage: i32, error_code: i32) {
        cl_stage_failed(stage, error_code);
    }
    fn cl_connection_started(&self) {
        cl_connection_started();
    }
    fn cl_connection_terminated_async(&self, error_code: i32) {
        cl_connection_terminated_async(error_code);
    }
    fn cl_rumble(&self, controller: u16, low_freq: u16, high_freq: u16) {
        cl_rumble(controller, low_freq, high_freq);
    }
    fn cl_connection_status_update(&self, status: i32) {
        cl_connection_status_update(status);
    }
    fn cl_set_hdr_mode(&self, enabled: bool, metadata_le_bytes: Option<&[u8]>) {
        cl_set_hdr_mode(enabled, metadata_le_bytes);
    }
    fn cl_rumble_triggers(&self, controller: u16, left: u16, right: u16) {
        cl_rumble_triggers(controller, left, right);
    }
    fn cl_set_motion_event_state(&self, controller: u16, motion_type: u8, report_rate_hz: u16) {
        cl_set_motion_event_state(controller, motion_type, report_rate_hz);
    }
    fn cl_set_controller_led(&self, controller: u16, r: u8, g: u8, b: u8) {
        cl_set_controller_led(controller, r, g, b);
    }
    fn dr_setup(&self, video_format: i32, width: i32, height: i32, redraw_rate: i32) -> i32 {
        dr_setup(video_format, width, height, redraw_rate)
    }
    fn dr_start(&self) {
        dr_start();
    }
    fn dr_stop(&self) {
        dr_stop();
    }
    fn dr_cleanup(&self) {
        dr_cleanup();
    }
    fn open_video_sink(&self) -> Option<Box<dyn VideoSink>> {
        let c = cache()?;
        let env = c.jvm.attach_current_thread_as_daemon().ok()?;
        let cap = 512 * 1024usize;
        let nb = env.new_byte_array(cap as i32).ok()?;
        let jbuf = env.new_global_ref(nb).ok()?;
        Some(Box::new(AndroidVideoSink { cache: c, jbuf, cap }))
    }
    fn ar_init(&self, audio_config: i32, sample_rate: i32, samples_per_frame: i32) -> i32 {
        ar_init(audio_config, sample_rate, samples_per_frame)
    }
    fn ar_start(&self) {
        ar_start();
    }
    fn ar_stop(&self) {
        ar_stop();
    }
    fn ar_cleanup(&self) {
        ar_cleanup();
    }
    fn open_audio_sink(&self, default_pcm_len: usize) -> Option<Box<dyn AudioSink>> {
        let c = cache()?;
        let env = c.jvm.attach_current_thread_as_daemon().ok()?;
        let len = default_pcm_len.max(480);
        let nb = env.new_short_array(len as i32).ok()?;
        let jbuf = env.new_global_ref(nb).ok()?;
        Some(Box::new(AndroidAudioSink { cache: c, jbuf, len }))
    }
}

pub fn init_bridge(env: &mut JNIEnv<'_>, clazz: &JClass<'_>) {
    let _ = BRIDGE.get_or_init(|| {
        let jvm = env.get_java_vm().expect("JavaVM");
        let bridge_class = env.new_global_ref(clazz).expect("MoonBridge GlobalRef");

        let dr_setup = env
            .get_static_method_id(clazz, "bridgeDrSetup", "(IIII)I")
            .expect("bridgeDrSetup");
        let dr_start = env
            .get_static_method_id(clazz, "bridgeDrStart", "()V")
            .expect("bridgeDrStart");
        let dr_stop = env
            .get_static_method_id(clazz, "bridgeDrStop", "()V")
            .expect("bridgeDrStop");
        let dr_cleanup = env
            .get_static_method_id(clazz, "bridgeDrCleanup", "()V")
            .expect("bridgeDrCleanup");
        let dr_submit = env
            .get_static_method_id(clazz, "bridgeDrSubmitDecodeUnit", "([BIIIICJJ)I")
            .expect("bridgeDrSubmitDecodeUnit");

        let ar_init = env
            .get_static_method_id(clazz, "bridgeArInit", "(III)I")
            .expect("bridgeArInit");
        let ar_start = env
            .get_static_method_id(clazz, "bridgeArStart", "()V")
            .expect("bridgeArStart");
        let ar_stop = env
            .get_static_method_id(clazz, "bridgeArStop", "()V")
            .expect("bridgeArStop");
        let ar_cleanup = env
            .get_static_method_id(clazz, "bridgeArCleanup", "()V")
            .expect("bridgeArCleanup");
        let ar_play = env
            .get_static_method_id(clazz, "bridgeArPlaySample", "([S)V")
            .expect("bridgeArPlaySample");

        let cl_stage_starting = env
            .get_static_method_id(clazz, "bridgeClStageStarting", "(I)V")
            .expect("bridgeClStageStarting");
        let cl_stage_complete = env
            .get_static_method_id(clazz, "bridgeClStageComplete", "(I)V")
            .expect("bridgeClStageComplete");
        let cl_stage_failed = env
            .get_static_method_id(clazz, "bridgeClStageFailed", "(II)V")
            .expect("bridgeClStageFailed");
        let cl_conn_started = env
            .get_static_method_id(clazz, "bridgeClConnectionStarted", "()V")
            .expect("bridgeClConnectionStarted");
        let cl_conn_terminated = env
            .get_static_method_id(clazz, "bridgeClConnectionTerminated", "(I)V")
            .expect("bridgeClConnectionTerminated");
        let cl_rumble = env
            .get_static_method_id(clazz, "bridgeClRumble", "(SSS)V")
            .expect("bridgeClRumble");
        let cl_conn_status = env
            .get_static_method_id(clazz, "bridgeClConnectionStatusUpdate", "(I)V")
            .expect("bridgeClConnectionStatusUpdate");
        let cl_set_hdr = env
            .get_static_method_id(clazz, "bridgeClSetHdrMode", "(Z[B)V")
            .expect("bridgeClSetHdrMode");
        let cl_rumble_triggers = env
            .get_static_method_id(clazz, "bridgeClRumbleTriggers", "(SSS)V")
            .expect("bridgeClRumbleTriggers");
        let cl_motion_state = env
            .get_static_method_id(clazz, "bridgeClSetMotionEventState", "(SBS)V")
            .expect("bridgeClSetMotionEventState");
        let cl_controller_led = env
            .get_static_method_id(clazz, "bridgeClSetControllerLED", "(SBBB)V")
            .expect("bridgeClSetControllerLED");

        let codec_step = env
            .find_class("com/limelight/nvstream/jni/MoonBridge$CodecBackend")
            .ok()
            .and_then(|c| env.get_method_id(&c, "step", "(II)I").ok());
        if env.exception_check().unwrap_or(false) {
            let _ = env.exception_clear();
        }

        let (dequeue_output, discard_output, present_output, output_pts) = (|| {
            let codec_cls = env.find_class("android/media/MediaCodec").ok()?;
            let info_cls = env.find_class("android/media/MediaCodec$BufferInfo").ok()?;
            let dq = env
                .get_method_id(
                    &codec_cls,
                    "dequeueOutputBuffer",
                    "(Landroid/media/MediaCodec$BufferInfo;J)I",
                )
                .ok()?;
            let disc = env
                .get_method_id(&codec_cls, "releaseOutputBuffer", "(IZ)V")
                .ok()?;
            let pres = env
                .get_method_id(&codec_cls, "releaseOutputBuffer", "(IJ)V")
                .ok()?;
            let pts = env
                .get_field_id(&info_cls, "presentationTimeUs", "J")
                .ok()?;
            Some((Some(dq), Some(disc), Some(pres), Some(pts)))
        })()
        .unwrap_or((None, None, None, None));
        if env.exception_check().unwrap_or(false) {
            let _ = env.exception_clear();
        }

        BridgeCache {
            jvm,
            bridge_class,
            dr_setup,
            dr_start,
            dr_stop,
            dr_cleanup,
            dr_submit,
            ar_init,
            ar_start,
            ar_stop,
            ar_cleanup,
            ar_play,
            cl_stage_starting,
            cl_stage_complete,
            cl_stage_failed,
            cl_conn_started,
            cl_conn_terminated,
            cl_rumble,
            cl_conn_status,
            cl_set_hdr,
            cl_rumble_triggers,
            cl_motion_state,
            cl_controller_led,
            codec_step,
            dequeue_output,
            discard_output,
            present_output,
            output_pts,
        }
    });
    register_platform_bridge(Arc::new(AndroidPlatformBridge));
}

pub fn cache() -> Option<&'static BridgeCache> {
    BRIDGE.get()
}

pub fn with_env<F, R>(default: R, f: F) -> R
where
    F: FnOnce(&mut JNIEnv<'_>, &'static BridgeCache) -> R,
{
    let Some(c) = BRIDGE.get() else {
        return default;
    };
    let Ok(mut guard) = c.jvm.attach_current_thread_as_daemon() else {
        return default;
    };
    let out = f(&mut guard, c);
    if guard.exception_check().unwrap_or(false) {
        let _ = guard.exception_clear();
    }
    out
}

unsafe fn call_void(env: &mut JNIEnv<'_>, c: &BridgeCache, method: JStaticMethodID, args: &[jvalue]) {
    let cls: &JClass<'_> = c.bridge_class.as_obj().into();
    let _ = env.call_static_method_unchecked(cls, method, ReturnType::Primitive(Primitive::Void), args);
}

unsafe fn call_int(
    env: &mut JNIEnv<'_>,
    c: &BridgeCache,
    method: JStaticMethodID,
    args: &[jvalue],
) -> Option<jint> {
    let cls: &JClass<'_> = c.bridge_class.as_obj().into();
    let res = env
        .call_static_method_unchecked(cls, method, ReturnType::Primitive(Primitive::Int), args)
        .ok()?;
    res.i().ok()
}

pub fn cl_stage_starting(stage: i32) {
    with_env((), |env, c| unsafe {
        call_void(env, c, c.cl_stage_starting, &[JValue::Int(stage).as_jni()]);
    });
}

pub fn cl_stage_complete(stage: i32) {
    with_env((), |env, c| unsafe {
        call_void(env, c, c.cl_stage_complete, &[JValue::Int(stage).as_jni()]);
    });
}

pub fn cl_stage_failed(stage: i32, error_code: i32) {
    with_env((), |env, c| unsafe {
        call_void(
            env,
            c,
            c.cl_stage_failed,
            &[JValue::Int(stage).as_jni(), JValue::Int(error_code).as_jni()],
        );
    });
}

pub fn cl_connection_started() {
    with_env((), |env, c| unsafe {
        call_void(env, c, c.cl_conn_started, &[]);
    });
}

pub fn cl_connection_terminated_async(error_code: i32) {
    std::thread::spawn(move || {
        with_env((), |env, c| unsafe {
            call_void(
                env,
                c,
                c.cl_conn_terminated,
                &[JValue::Int(error_code).as_jni()],
            );
        });
    });
}

pub fn cl_rumble(controller: u16, low_freq: u16, high_freq: u16) {
    with_env((), |env, c| unsafe {
        call_void(
            env,
            c,
            c.cl_rumble,
            &[
                JValue::Short(controller as jshort).as_jni(),
                JValue::Short(low_freq as jshort).as_jni(),
                JValue::Short(high_freq as jshort).as_jni(),
            ],
        );
    });
}

pub fn cl_connection_status_update(status: i32) {
    with_env((), |env, c| unsafe {
        call_void(env, c, c.cl_conn_status, &[JValue::Int(status).as_jni()]);
    });
}

pub fn cl_set_hdr_mode(enabled: bool, metadata_le_bytes: Option<&[u8]>) {
    with_env((), |env, c| {
        let _ = env.with_local_frame(4, |env| {
            let meta_arr = if enabled {
                if let Some(bytes) = metadata_le_bytes {
                    env.byte_array_from_slice(bytes).ok()
                } else {
                    None
                }
            } else {
                None
            };
            let meta_jval = match meta_arr {
                Some(ref arr) => JValue::Object(arr.as_ref()).as_jni(),
                None => JValue::Object(&jni::objects::JObject::null()).as_jni(),
            };
            unsafe {
                call_void(
                    env,
                    c,
                    c.cl_set_hdr,
                    &[
                        JValue::Bool(if enabled { JNI_TRUE } else { 0 } as jboolean).as_jni(),
                        meta_jval,
                    ],
                );
            }
            Ok::<_, jni::errors::Error>(())
        });
    });
}

pub fn cl_rumble_triggers(controller: u16, left: u16, right: u16) {
    with_env((), |env, c| unsafe {
        call_void(
            env,
            c,
            c.cl_rumble_triggers,
            &[
                JValue::Short(controller as jshort).as_jni(),
                JValue::Short(left as jshort).as_jni(),
                JValue::Short(right as jshort).as_jni(),
            ],
        );
    });
}

pub fn cl_set_motion_event_state(controller: u16, motion_type: u8, report_rate_hz: u16) {
    with_env((), |env, c| unsafe {
        call_void(
            env,
            c,
            c.cl_motion_state,
            &[
                JValue::Short(controller as jshort).as_jni(),
                JValue::Byte(motion_type as i8).as_jni(),
                JValue::Short(report_rate_hz as jshort).as_jni(),
            ],
        );
    });
}

pub fn cl_set_controller_led(controller: u16, r: u8, g: u8, b: u8) {
    with_env((), |env, c| unsafe {
        call_void(
            env,
            c,
            c.cl_controller_led,
            &[
                JValue::Short(controller as jshort).as_jni(),
                JValue::Byte(r as i8).as_jni(),
                JValue::Byte(g as i8).as_jni(),
                JValue::Byte(b as i8).as_jni(),
            ],
        );
    });
}

pub fn dr_setup(video_format: i32, width: i32, height: i32, redraw_rate: i32) -> i32 {
    with_env(-1, |env, c| unsafe {
        call_int(
            env,
            c,
            c.dr_setup,
            &[
                JValue::Int(video_format).as_jni(),
                JValue::Int(width).as_jni(),
                JValue::Int(height).as_jni(),
                JValue::Int(redraw_rate).as_jni(),
            ],
        )
        .unwrap_or(-1)
    })
}

pub fn dr_start() {
    with_env((), |env, c| unsafe { call_void(env, c, c.dr_start, &[]) });
}

pub fn dr_stop() {
    with_env((), |env, c| unsafe { call_void(env, c, c.dr_stop, &[]) });
}

pub fn dr_cleanup() {
    with_env((), |env, c| unsafe { call_void(env, c, c.dr_cleanup, &[]) });
}

#[allow(clippy::too_many_arguments)]
pub fn dr_submit_decode_unit(
    env: &mut JNIEnv<'_>,
    c: &BridgeCache,
    jbuf: &JByteArray<'_>,
    data: &[u8],
    unit_type: i32,
    frame_number: i32,
    frame_type: i32,
    host_latency_100us: u16,
    receive_time_ms: i64,
    enqueue_time_ms: i64,
) -> i32 {
    let i8_slice = unsafe { std::slice::from_raw_parts(data.as_ptr() as *const i8, data.len()) };
    if env.set_byte_array_region(jbuf, 0, i8_slice).is_err() {
        let _ = env.exception_clear();
        return -1;
    }
    let res = unsafe {
        call_int(
            env,
            c,
            c.dr_submit,
            &[
                JValue::Object(jbuf.as_ref()).as_jni(),
                JValue::Int(data.len() as jint).as_jni(),
                JValue::Int(unit_type).as_jni(),
                JValue::Int(frame_number).as_jni(),
                JValue::Int(frame_type).as_jni(),
                JValue::Char(host_latency_100us as jchar).as_jni(),
                JValue::Long(receive_time_ms as jlong).as_jni(),
                JValue::Long(enqueue_time_ms as jlong).as_jni(),
            ],
        )
    };
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_clear();
        return -1;
    }
    res.unwrap_or(-1)
}

pub fn ar_init(audio_config: i32, sample_rate: i32, samples_per_frame: i32) -> i32 {
    with_env(-1, |env, c| unsafe {
        call_int(
            env,
            c,
            c.ar_init,
            &[
                JValue::Int(audio_config).as_jni(),
                JValue::Int(sample_rate).as_jni(),
                JValue::Int(samples_per_frame).as_jni(),
            ],
        )
        .unwrap_or(-1)
    })
}

pub fn ar_start() {
    with_env((), |env, c| unsafe { call_void(env, c, c.ar_start, &[]) });
}

pub fn ar_stop() {
    with_env((), |env, c| unsafe { call_void(env, c, c.ar_stop, &[]) });
}

pub fn ar_cleanup() {
    with_env((), |env, c| unsafe { call_void(env, c, c.ar_cleanup, &[]) });
}

pub fn ar_play_sample(env: &mut JNIEnv<'_>, c: &BridgeCache, jbuf: &JShortArray<'_>, pcm: &[i16]) {
    if env.set_short_array_region(jbuf, 0, pcm).is_err() {
        let _ = env.exception_clear();
        return;
    }
    unsafe {
        call_void(env, c, c.ar_play, &[JValue::Object(jbuf.as_ref()).as_jni()]);
    }
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_clear();
    }
}
