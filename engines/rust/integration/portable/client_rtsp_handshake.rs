use std::ffi::{c_char, c_void, CStr};
use std::{ptr, slice};

pub(crate) const OPTIONS: i32 = 0;
pub(crate) const DESCRIBE: i32 = 1;
pub(crate) const AUDIO: i32 = 2;
pub(crate) const VIDEO: i32 = 3;
pub(crate) const CONTROL: i32 = 4;
pub(crate) const ANNOUNCE: i32 = 5;
pub(crate) const PLAY_ALL: i32 = 6;
pub(crate) const PLAY_VIDEO: i32 = 7;
pub(crate) const PLAY_AUDIO: i32 = 8;

#[repr(C)]
pub struct Configuration {
    pub major: i32,
    pub minor: i32,
    pub patch: i32,
    pub bitrate: i32,
    pub channels: i32,
    pub slow_opus: bool,
    pub remote: bool,
}

#[repr(C)]
pub struct Operations {
    pub prepare: unsafe extern "C" fn(*mut c_void, bool, i32, bool),
    pub open_enet: unsafe extern "C" fn() -> i32,
    pub exchange: unsafe extern "C" fn(*mut c_void, i32, *const c_char) -> i32,
    pub cleanup: unsafe extern "C" fn(),
}

/// The context and callbacks belong to the current native RTSP session.
/// Targets are NUL terminated and live for the duration of the call.
#[no_mangle]
pub unsafe extern "C" fn pl_client_rtsp_handshake(
    context: *mut c_void,
    config: &Configuration,
    ops: &Operations,
) -> i32 {
    let use_enet = (5..=7).contains(&config.major) && config.patch < 404;
    let modern = (config.major, config.minor, config.patch) >= (7, 1, 431);
    let version = match config.major {
        3 => 10,
        4 => 11,
        5 => 12,
        6 => 13,
        _ => 14,
    };
    let prefer_session_url =
        config.bitrate >= 15_000 && !config.slow_opus && (!config.remote || config.channels <= 2);
    (ops.prepare)(context, use_enet, version, prefer_session_url);
    let run = || {
        if use_enet {
            let status = (ops.open_enet)();
            if status != 0 {
                return status;
            }
        }
        let stream_ids = config.major >= 5;
        let audio = if stream_ids {
            c"streamid=audio/0/0"
        } else {
            c"streamid=audio"
        };
        let video = if stream_ids {
            c"streamid=video/0/0"
        } else {
            c"streamid=video"
        };
        let control = if modern {
            c"streamid=control/13/0"
        } else {
            c"streamid=control/1/0"
        };
        let announce = if modern { control } else { c"streamid=video" };
        let steps = [
            (OPTIONS, ptr::null(), true),
            (DESCRIBE, ptr::null(), true),
            (AUDIO, audio.as_ptr(), true),
            (VIDEO, video.as_ptr(), true),
            (CONTROL, control.as_ptr(), stream_ids),
            (ANNOUNCE, announce.as_ptr(), true),
            (PLAY_ALL, c"/".as_ptr(), modern),
            (PLAY_VIDEO, c"streamid=video".as_ptr(), !modern),
            (PLAY_AUDIO, c"streamid=audio".as_ptr(), !modern),
        ];
        for (step, target, enabled) in steps {
            if enabled {
                let status = (ops.exchange)(context, step, target);
                if status != 0 {
                    return status;
                }
            }
        }
        0
    };
    let status = run();
    (ops.cleanup)();
    status
}

#[no_mangle]
pub extern "C" fn pl_client_rtsp_video_format(
    client: u32,
    server: u32,
    av1_in_sdp: bool,
    hevc_in_sdp: bool,
) -> u32 {
    let (profiles, default): (&[(u32, u32)], u32) = if av1_in_sdp && client & 0xf000 != 0 {
        (
            &[(0x400000, 0x8000), (0x020000, 0x2000), (0x200000, 0x4000)],
            0x1000,
        )
    } else if hevc_in_sdp && client & 0x0f00 != 0 {
        (
            &[(0x100000, 0x0800), (0x000200, 0x0200), (0x080000, 0x0400)],
            0x0100,
        )
    } else {
        (&[(0x040000, 0x0004)], 0x0001)
    };
    profiles
        .iter()
        .find_map(|&(capability, format)| {
            (server & capability != 0 && client & format != 0).then_some(format)
        })
        .unwrap_or(default)
}

fn after<'a>(bytes: &'a [u8], marker: &[u8]) -> Option<&'a [u8]> {
    let offset = bytes
        .windows(marker.len())
        .position(|part| part == marker)?;
    Some(&bytes[offset + marker.len()..])
}

// MSVC long and unsigned long are 32 bits on Windows x64. Match their
// prefix conversion, including octal, sign handling, and overflow saturation.
fn number_prefix(bytes: &[u8], auto_base: bool) -> (bool, Option<u32>) {
    let bytes = bytes
        .iter()
        .position(|byte| !matches!(byte, b' ' | b'\t'..=b'\r'))
        .map_or(&[][..], |start| &bytes[start..]);
    let (negative, bytes) = match bytes {
        [b'-', rest @ ..] => (true, rest),
        [b'+', rest @ ..] => (false, rest),
        _ => (false, bytes),
    };
    let (base, bytes) = match (auto_base, bytes) {
        (true, [b'0', b'x' | b'X', rest @ ..]) => (16, rest),
        (true, [b'0', ..]) => (8, bytes),
        _ => (10, bytes),
    };
    let mut value = 0u32;
    for digit in bytes
        .iter()
        .map_while(|&byte| char::from(byte).to_digit(base))
    {
        let Some(next) = value.checked_mul(base).and_then(|v| v.checked_add(digit)) else {
            return (negative, None);
        };
        value = next;
    }
    (negative, Some(value))
}

fn unsigned_attribute(bytes: &[u8]) -> u32 {
    match number_prefix(bytes, true) {
        (true, Some(value)) => value.wrapping_neg(),
        (false, Some(value)) => value,
        (_, None) => u32::MAX,
    }
}

fn sdp_attribute(payload: &[u8], name: &[u8]) -> u32 {
    after(payload, name)
        .and_then(|rest| after(rest, b":"))
        .map_or(0, unsigned_attribute)
}

#[repr(C)]
pub struct Description {
    video_format: u32,
    feature_flags: u32,
    encryption_supported: u32,
    encryption_requested: u32,
    reference_frame_invalidation: bool,
}

/// `payload` contains `length` initialized bytes. `out` points to writable
/// output storage. RTSP DESCRIBE metadata precedes the first NUL as in Moonlight.
#[no_mangle]
pub unsafe extern "C" fn pl_client_rtsp_description(
    payload: *const u8,
    length: i32,
    client_formats: u32,
    server_formats: u32,
    out: *mut Description,
) -> bool {
    if payload.is_null() || length <= 0 {
        return false;
    }
    let bytes = slice::from_raw_parts(payload, length as usize);
    let end = bytes
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(bytes.len());
    let sdp = &bytes[..end];
    out.write(Description {
        video_format: pl_client_rtsp_video_format(
            client_formats,
            server_formats,
            after(sdp, b"AV1/90000").is_some(),
            after(sdp, b"sprop-parameter-sets=AAAAAU").is_some(),
        ),
        feature_flags: sdp_attribute(sdp, b"x-ss-general.featureFlags"),
        encryption_supported: sdp_attribute(sdp, b"x-ss-general.encryptionSupported"),
        encryption_requested: sdp_attribute(sdp, b"x-ss-general.encryptionRequested"),
        reference_frame_invalidation: after(sdp, b"x-nv-video[0].refPicInvalidation").is_some(),
    });
    true
}

#[repr(C)]
pub struct SetupMetadata {
    session: *const c_char,
    session_length: usize,
    connect_data: u32,
    port: u16,
    port_from_header: bool,
    ping: [u8; 16],
}

fn transport_port(transport: &[u8]) -> Option<u16> {
    let start = after(transport, b"server_port=")?;
    match number_prefix(start, false) {
        (false, Some(port @ 1..=65535)) => Some(port as u16),
        _ => None,
    }
}

fn session_token(session: &[u8]) -> Option<&[u8]> {
    // strtok skips leading delimiters and stops at the first later delimiter.
    session
        .split(|&byte| byte == b';')
        .find(|token| !token.is_empty())
}

unsafe fn optional_string<'a>(value: *const c_char) -> &'a [u8] {
    if value.is_null() {
        &[]
    } else {
        CStr::from_ptr(value).to_bytes()
    }
}

/// Non-null header pointers refer to NUL-terminated strings. The returned
/// session span is borrowed until the native response is freed. `out` points
/// to writable storage.
#[no_mangle]
pub unsafe extern "C" fn pl_client_rtsp_setup_metadata(
    step: i32,
    transport: *const c_char,
    extension: *const c_char,
    session: *const c_char,
    out: *mut SetupMetadata,
) {
    let port = transport_port(optional_string(transport));
    let extension = optional_string(extension);
    let session = (step == AUDIO)
        .then(|| session_token(optional_string(session)))
        .flatten();
    let fallback = match step {
        AUDIO => 48000,
        VIDEO => 47998,
        CONTROL => 47999,
        _ => 0,
    };
    out.write(SetupMetadata {
        session: session.map_or(ptr::null(), |value| value.as_ptr().cast()),
        session_length: session.map_or(0, |value| value.len()),
        connect_data: if step == CONTROL {
            unsigned_attribute(extension)
        } else {
            0
        },
        port: port.unwrap_or(fallback),
        port_from_header: port.is_some(),
        ping: if matches!(step, AUDIO | VIDEO) {
            extension.try_into().unwrap_or([0; 16])
        } else {
            [0; 16]
        },
    });
}
