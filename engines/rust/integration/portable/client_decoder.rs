use std::collections::VecDeque;

const FAILED_DECODES_RESET_THRESHOLD: u32 = 20;

// Values are shared with the C decoder adapter in piulink_client_decoder.h.
#[repr(i32)]
pub enum DecoderAttemptKind {
    Done = 0,
    HwAccel = 1,
    HardwareZeroCopy = 2,
    HardwareCopyback = 3,
    Software = 4,
}

#[repr(C)]
pub struct DecoderAttempt {
    pub kind: DecoderAttemptKind,
    pub pass: i32,
}

#[no_mangle]
pub extern "C" fn pl_client_decoder_attempt(
    allow_hardware: bool,
    allow_software: bool,
    last_hwaccel_pass: u8,
    index: u32,
) -> DecoderAttempt {
    use DecoderAttemptKind::*;

    // A successful attempt returns the decoder to the caller. On failure the Qt
    // adapter requests the next index, preserving the same failed-codec set.
    let hardware_count = if allow_hardware {
        3 + u32::from(last_hwaccel_pass)
    } else {
        0
    };
    let (kind, pass) = if index < hardware_count {
        match index {
            0 => (HwAccel, 0),
            1 => (HardwareZeroCopy, 0),
            2 => (HardwareCopyback, 0),
            _ => (HwAccel, (index - 2) as i32),
        }
    } else if index == hardware_count && allow_software {
        (Software, 0)
    } else {
        (Done, 0)
    };
    DecoderAttempt { kind, pass }
}

const MAX_CPU_SLICES: i32 = 4;
const RFI_HEVC: i32 = 0x4;
const PULL_RENDERER: i32 = 0x20;
const RFI_AV1: i32 = 0x40;

#[no_mangle]
pub extern "C" fn pl_client_decoder_threads(hardware: bool, cpu_count: i32) -> i32 {
    if hardware { 1 } else { cpu_count.min(MAX_CPU_SLICES) }
}

/// The codec pointer, when supplied, is FFmpeg's NUL-terminated AVCodec name.
#[no_mangle]
pub unsafe extern "C" fn pl_client_decoder_capabilities(
    overridden: bool,
    base: i32,
    hardware: bool,
    has_hwaccel: bool,
    cpu_count: i32,
    codec: *const std::ffi::c_char,
) -> i32 {
    let caps = if overridden || has_hwaccel {
        base
    } else if !hardware {
        let slices = pl_client_decoder_threads(false, cpu_count) as u8;
        base | (i32::from(slices) << 24) | RFI_HEVC | RFI_AV1
    } else if !codec.is_null() && std::ffi::CStr::from_ptr(codec).to_bytes() == b"hevc_nvv4l2" {
        RFI_HEVC
    } else {
        0
    };
    caps | PULL_RENDERER
}

#[derive(Default)]
pub struct DecoderState {
    pending: VecDeque<FrameInfo>,
    accepted_packet: bool,
    last_frame: Option<u32>,
    consecutive_failures: u32,
    size: (i32, i32),
}

struct FrameInfo {
    number: u32,
    timing: FrameTiming,
}

#[repr(C)]
pub struct FrameTiming {
    pub enqueue_ms: u64,
    pub presentation_ms: u32,
}

#[repr(C)]
pub struct FrameArrival {
    pub missing: u32,
    pub accepted: bool,
    pub first: bool,
}

// The decoder thread owns this state while streaming. C++ joins the thread
// before clearing or freeing it and binds the size before starting the thread.
#[no_mangle]
pub extern "C" fn pl_client_decoder_new() -> *mut DecoderState {
    Box::into_raw(Box::new(DecoderState::default()))
}

#[no_mangle]
pub unsafe extern "C" fn pl_client_decoder_free(state: *mut DecoderState) {
    drop(Box::from_raw(state));
}

#[no_mangle]
pub unsafe extern "C" fn pl_client_decoder_clear_pending(state: *mut DecoderState) {
    let state = &mut *state;
    state.pending.clear();
    state.accepted_packet = false;
}

#[no_mangle]
pub unsafe extern "C" fn pl_client_decoder_configure(
    state: *mut DecoderState,
    width: i32,
    height: i32,
) {
    (*state).size = (width, height);
}

#[no_mangle]
pub unsafe extern "C" fn pl_client_decoder_needs_resize(
    state: *const DecoderState,
    width: i32,
    height: i32,
) -> bool {
    (1..=8192).contains(&width) && (1..=8192).contains(&height) && (width, height) != (*state).size
}

#[no_mangle]
pub unsafe extern "C" fn pl_client_decoder_observe(
    state: *mut DecoderState,
    frame: u32,
    is_idr: bool,
) -> FrameArrival {
    let state = &mut *state;
    let mut arrival = FrameArrival {
        missing: 0,
        accepted: state.accepted_packet || is_idr,
        first: false,
    };
    if !arrival.accepted {
        return arrival;
    }
    if let Some(last) = state.last_frame {
        // Frame numbers wrap at 32 bits. Late frames and duplicates must not
        // add billions of drops to the statistics or move the baseline back.
        let advance = frame.wrapping_sub(last);
        if (1..(1 << 31)).contains(&advance) {
            arrival.missing = advance - 1;
            state.last_frame = Some(frame);
        }
    } else {
        arrival.first = true;
        state.last_frame = Some(frame);
    }
    arrival
}

#[no_mangle]
pub unsafe extern "C" fn pl_client_decoder_submitted(
    state: *mut DecoderState,
    frame: u32,
    enqueue_ms: u64,
    presentation_ms: u32,
) {
    let state = &mut *state;
    state.accepted_packet = true;
    state.pending.push_back(FrameInfo {
        number: frame,
        timing: FrameTiming {
            enqueue_ms,
            presentation_ms,
        },
    });
}

#[no_mangle]
pub unsafe extern "C" fn pl_client_decoder_pending(state: *const DecoderState) -> bool {
    !(*state).pending.is_empty()
}

#[no_mangle]
pub unsafe extern "C" fn pl_client_decoder_front_number(state: *const DecoderState) -> i32 {
    (*state)
        .pending
        .front()
        .map_or(-1, |frame| frame.number as i32)
}

#[no_mangle]
pub unsafe extern "C" fn pl_client_decoder_decoded(
    state: *mut DecoderState,
    timing: *mut FrameTiming,
) -> bool {
    let state = &mut *state;
    state.consecutive_failures = 0;
    let Some(frame) = state.pending.pop_front() else {
        return false;
    };
    timing.write(frame.timing);
    true
}

#[no_mangle]
pub unsafe extern "C" fn pl_client_decoder_failed(state: *mut DecoderState) -> bool {
    let state = &mut *state;
    state.consecutive_failures = state.consecutive_failures.saturating_add(1);
    state.consecutive_failures == FAILED_DECODES_RESET_THRESHOLD
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decoder_attempt_respects_adapter_pass_limits_and_exhaustion() {
        use DecoderAttemptKind::*;
        for (hardware, software, max_pass, index, kind, pass) in [
            (true, true, 0, 3, Software, 0),
            (true, true, 255, 257, HwAccel, 255),
            (true, true, 255, 258, Software, 0),
            (true, false, 255, 258, Done, 0),
            (false, true, 255, 0, Software, 0),
            (false, false, 255, 0, Done, 0),
            (true, true, 255, u32::MAX, Done, 0),
        ] {
            let attempt = pl_client_decoder_attempt(hardware, software, max_pass, index);
            assert_eq!((attempt.kind as i32, attempt.pass), (kind as i32, pass));
        }
    }

    #[test]
    fn duplicate_and_late_arrivals_do_not_inflate_loss() {
        let mut state = DecoderState::default();
        unsafe {
            assert!(pl_client_decoder_observe(&mut state, 10, true).first);
            pl_client_decoder_submitted(&mut state, 10, 80, 23);
            for number in [10, 4, 9] {
                let arrival = pl_client_decoder_observe(&mut state, number, false);
                assert!(arrival.accepted);
                assert_eq!(arrival.missing, 0);
            }
            assert_eq!(pl_client_decoder_observe(&mut state, 12, false).missing, 1);
        }
    }

    #[test]
    fn frame_zero_is_counted_after_wrap() {
        let mut state = DecoderState::default();
        unsafe {
            assert!(pl_client_decoder_observe(&mut state, u32::MAX - 1, true).first);
            pl_client_decoder_submitted(&mut state, u32::MAX - 1, 5, 100);
            let arrival = pl_client_decoder_observe(&mut state, 0, false);
            assert!(!arrival.first);
            assert_eq!(arrival.missing, 1);
            assert_eq!(pl_client_decoder_observe(&mut state, 1, false).missing, 0);
        }
    }
}
