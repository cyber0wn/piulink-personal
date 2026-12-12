//! Admission and completion of Android's public LiStartConnection path.

use crate::connection::{pl_connection_reset, pl_connection_start, pl_rtsp_url_port};
use std::ffi::{c_char, c_long, c_void, CStr};

const PULL_RENDERER: i32 = 0x20;
const DIRECT_SUBMIT: i32 = 0x01;
const AVC_REFERENCE_INVALIDATION: i32 = 0x02;
const AVC_FORMATS: i32 = 0x0f;

#[repr(u8)]
enum Diagnostic {
    PullWithSubmit,
    PullWithDirectSubmit,
    MissingServerCodec,
    MissingVersion,
    AddressAllocationFailed,
    InvalidAudio,
    InvalidPacketSize,
    OddHeight,
    LargeAvc,
    Above8k,
    GfeAvc4k,
}

#[repr(C)]
pub struct Request {
    version: *const c_char,
    url: *const c_char,
    packet_size: *mut i32,
    height: *mut i32,
    video_capabilities: *mut i32,
    width: i32,
    audio_configuration: i32,
    supported_video_formats: i32,
    decoder_capabilities: i32,
    server_codec_modes: i32,
    has_submit: bool,
}

#[repr(C)]
pub struct Ops {
    prepare: unsafe extern "C" fn(*mut c_void, *const i32, u16) -> bool,
    log: unsafe extern "C" fn(*mut c_void, u8, i32, i32),
    stage: extern "C" fn(*mut c_void, u8) -> i32,
    notify: extern "C" fn(u8, u8, i32),
    stop: extern "C" fn(),
    mouse_move: extern "C" fn(i16, i16) -> i32,
    sleep: extern "C" fn(i32),
    connected: extern "C" fn(),
}

// Moonlight's legacy parser uses strtol and skips one separator byte.
// Keep decimal signs, whitespace, saturation at C long, and zero-filled
// omitted components before narrowing each result to C int.
fn version_quad(mut text: &[u8]) -> [i32; 4] {
    let mut version = [0; 4];
    for result in &mut version {
        let spaces = text
            .iter()
            .take_while(|byte| matches!(byte, b' ' | b'\t'..=b'\r'))
            .count();
        let mut offset = spaces;
        let negative = text.get(offset) == Some(&b'-');
        if matches!(text.get(offset), Some(b'-' | b'+')) {
            offset += 1;
        }
        let digit_start = offset;
        let limit = c_long::MAX as u64 + u64::from(negative);
        let mut magnitude = 0u64;
        while let Some(&digit @ b'0'..=b'9') = text.get(offset) {
            magnitude = magnitude
                .saturating_mul(10)
                .saturating_add(u64::from(digit - b'0'))
                .min(limit);
            offset += 1;
        }
        if offset == digit_start {
            offset = 0;
        } else {
            *result = if negative {
                0u64.wrapping_sub(magnitude) as i32
            } else {
                magnitude as i32
            };
        }
        text = &text[(offset + 1).min(text.len())..];
    }
    version
}

unsafe fn start(context: *mut c_void, request: &Request, ops: &Ops) -> i32 {
    let diagnostic = |kind| (ops.log)(context, kind as u8, 0, 0);
    if request.decoder_capabilities & PULL_RENDERER != 0 {
        if request.has_submit {
            diagnostic(Diagnostic::PullWithSubmit);
            return -1;
        }
        if request.decoder_capabilities & DIRECT_SUBMIT != 0 {
            diagnostic(Diagnostic::PullWithDirectSubmit);
            return -1;
        }
    }
    if request.server_codec_modes == 0 {
        diagnostic(Diagnostic::MissingServerCodec);
        return -1;
    }
    if request.version.is_null() {
        diagnostic(Diagnostic::MissingVersion);
        return -1;
    }
    let version = version_quad(CStr::from_ptr(request.version).to_bytes());
    if !(ops.prepare)(context, version.as_ptr(), pl_rtsp_url_port(request.url)) {
        diagnostic(Diagnostic::AddressAllocationFailed);
        return -1;
    }
    pl_connection_reset();

    let audio = request.audio_configuration as u32;
    if audio & 0xff != 0xca || (audio >> 8) & 0xff > 8 {
        diagnostic(Diagnostic::InvalidAudio);
        return -1;
    }

    let packet = request.packet_size.read();
    let aligned = packet - packet % 16;
    request.packet_size.write(aligned);
    if aligned <= 0 {
        diagnostic(Diagnostic::InvalidPacketSize);
        return -1;
    }

    let height = request.height.read();
    let even_height = height & !1;
    if height != even_height {
        (ops.log)(context, Diagnostic::OddHeight as u8, height, even_height);
        request.height.write(even_height);
    }

    if request.supported_video_formats & !AVC_FORMATS == 0
        && (request.width > 4096 || even_height > 4096)
    {
        diagnostic(Diagnostic::LargeAvc);
    } else if request.width > 8192 || even_height > 8192 {
        diagnostic(Diagnostic::Above8k);
    }

    let capabilities = request.video_capabilities.read();
    if request.width == 3840
        && even_height == 2160
        && version[3] >= 0
        && capabilities & AVC_REFERENCE_INVALIDATION != 0
    {
        diagnostic(Diagnostic::GfeAvc4k);
        request
            .video_capabilities
            .write(capabilities & !AVC_REFERENCE_INVALIDATION);
    }

    let error = pl_connection_start(context, ops.stage, ops.notify);
    if error != 0 {
        return error;
    }
    for delta in [1, -1] {
        (ops.mouse_move)(delta, delta);
        (ops.sleep)(10);
    }
    (ops.connected)();
    0
}

/// The C request's mutable pointers refer to the installed native configuration
/// and remain valid through synchronous startup. Callers serialize starts/stops.
#[no_mangle]
pub unsafe extern "C" fn pl_android_connection_start(
    context: *mut c_void,
    request: &Request,
    ops: &Ops,
) -> i32 {
    let error = start(context, request, ops);
    if error != 0 {
        (ops.stop)();
    }
    error
}

// Only the automatically discovered remote route uses Android's 1 KiB cap.
#[no_mangle]
pub extern "C" fn pl_android_connection_packet_cap(
    route: &mut i32,
    private_route: extern "C" fn() -> bool,
) -> i32 {
    if *route != 2 {
        return 0;
    }
    let remote = !private_route();
    *route = i32::from(remote);
    if remote {
        1024
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_parsing_preserves_partial_signed_and_legacy_separators() {
        for (text, version) in [
            ("7.1.446.-1", [7, 1, 446, -1]),
            ("7", [7, 0, 0, 0]),
            ("  +7x1.-3", [7, 1, -3, 0]),
            ("v7..22", [0, 7, 0, 22]),
            ("", [0; 4]),
        ] {
            assert_eq!(version_quad(text.as_bytes()), version);
        }
    }
}
