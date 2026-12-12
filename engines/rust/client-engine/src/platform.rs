use std::sync::{Arc, Mutex};

pub trait VideoSink {
    #[allow(clippy::too_many_arguments)]
    fn submit_decode_unit(
        &mut self,
        data: &[u8],
        unit_type: i32,
        frame_number: i32,
        frame_type: i32,
        host_latency_100us: u16,
        receive_time_ms: i64,
        enqueue_time_ms: i64,
    ) -> i32;
}

pub trait AudioSink {
    fn play_sample(&mut self, pcm: &[i16]);
}

pub trait ClientPlatformBridge: Send + Sync + 'static {
    fn cl_stage_starting(&self, stage: i32);
    fn cl_stage_complete(&self, stage: i32);
    fn cl_stage_failed(&self, stage: i32, error_code: i32);
    fn cl_connection_started(&self);
    fn cl_connection_terminated_async(&self, error_code: i32);
    fn cl_rumble(&self, controller: u16, low_freq: u16, high_freq: u16);
    fn cl_connection_status_update(&self, status: i32);
    fn cl_set_hdr_mode(&self, enabled: bool, metadata_le_bytes: Option<&[u8]>);
    fn cl_rumble_triggers(&self, controller: u16, left: u16, right: u16);
    fn cl_set_motion_event_state(&self, controller: u16, motion_type: u8, report_rate_hz: u16);
    fn cl_set_controller_led(&self, controller: u16, r: u8, g: u8, b: u8);

    fn dr_setup(&self, video_format: i32, width: i32, height: i32, redraw_rate: i32) -> i32;
    fn dr_start(&self);
    fn dr_stop(&self);
    fn dr_cleanup(&self);
    fn open_video_sink(&self) -> Option<Box<dyn VideoSink>>;

    fn ar_init(&self, audio_config: i32, sample_rate: i32, samples_per_frame: i32) -> i32;
    fn ar_start(&self);
    fn ar_stop(&self);
    fn ar_cleanup(&self);
    fn open_audio_sink(&self, default_pcm_len: usize) -> Option<Box<dyn AudioSink>>;

    #[cfg(unix)]
    fn bind_socket_fd(
        &self,
        _raw_fd: std::os::fd::RawFd,
        _network_handle: u64,
    ) -> std::io::Result<()> {
        Ok(())
    }
}

static PLATFORM_BRIDGE: Mutex<Option<Arc<dyn ClientPlatformBridge>>> = Mutex::new(None);

pub fn register_platform_bridge(bridge: Arc<dyn ClientPlatformBridge>) -> bool {
    crate::session::with_idle_lifecycle(|| {
        let Ok(mut current) = PLATFORM_BRIDGE.lock() else {
            return false;
        };
        *current = Some(bridge);
        true
    })
}

pub fn bridge() -> Option<Arc<dyn ClientPlatformBridge>> {
    PLATFORM_BRIDGE.lock().ok()?.clone()
}

pub fn cl_stage_starting(stage: i32) {
    if let Some(b) = bridge() {
        b.cl_stage_starting(stage);
    }
}

pub fn cl_stage_complete(stage: i32) {
    if let Some(b) = bridge() {
        b.cl_stage_complete(stage);
    }
}

pub fn cl_stage_failed(stage: i32, error_code: i32) {
    if let Some(b) = bridge() {
        b.cl_stage_failed(stage, error_code);
    }
}

pub fn cl_connection_started() {
    if let Some(b) = bridge() {
        b.cl_connection_started();
    }
}

pub fn cl_connection_terminated_async(error_code: i32) {
    if let Some(b) = bridge() {
        b.cl_connection_terminated_async(error_code);
    }
}

pub fn cl_rumble(controller: u16, low_freq: u16, high_freq: u16) {
    if let Some(b) = bridge() {
        b.cl_rumble(controller, low_freq, high_freq);
    }
}

pub fn cl_connection_status_update(status: i32) {
    if let Some(b) = bridge() {
        b.cl_connection_status_update(status);
    }
}

pub fn cl_set_hdr_mode(enabled: bool, metadata_le_bytes: Option<&[u8]>) {
    if let Some(b) = bridge() {
        b.cl_set_hdr_mode(enabled, metadata_le_bytes);
    }
}

pub fn cl_rumble_triggers(controller: u16, left: u16, right: u16) {
    if let Some(b) = bridge() {
        b.cl_rumble_triggers(controller, left, right);
    }
}

pub fn cl_set_motion_event_state(controller: u16, motion_type: u8, report_rate_hz: u16) {
    if let Some(b) = bridge() {
        b.cl_set_motion_event_state(controller, motion_type, report_rate_hz);
    }
}

pub fn cl_set_controller_led(controller: u16, r: u8, g: u8, blue: u8) {
    if let Some(b) = bridge() {
        b.cl_set_controller_led(controller, r, g, blue);
    }
}

pub fn dr_setup(video_format: i32, width: i32, height: i32, redraw_rate: i32) -> i32 {
    bridge().map_or(-1, |b| b.dr_setup(video_format, width, height, redraw_rate))
}

pub fn dr_start() {
    if let Some(b) = bridge() {
        b.dr_start();
    }
}

pub fn dr_stop() {
    if let Some(b) = bridge() {
        b.dr_stop();
    }
}

pub fn dr_cleanup() {
    if let Some(b) = bridge() {
        b.dr_cleanup();
    }
}

pub fn ar_init(audio_config: i32, sample_rate: i32, samples_per_frame: i32) -> i32 {
    bridge().map_or(-1, |b| b.ar_init(audio_config, sample_rate, samples_per_frame))
}

pub fn ar_start() {
    if let Some(b) = bridge() {
        b.ar_start();
    }
}

pub fn ar_stop() {
    if let Some(b) = bridge() {
        b.ar_stop();
    }
}

pub fn ar_cleanup() {
    if let Some(b) = bridge() {
        b.ar_cleanup();
    }
}
