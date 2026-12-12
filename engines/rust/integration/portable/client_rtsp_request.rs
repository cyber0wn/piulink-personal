use crate::{
    client_rtsp_handshake::{
        ANNOUNCE, AUDIO, CONTROL, DESCRIBE, OPTIONS, PLAY_ALL, PLAY_AUDIO, PLAY_VIDEO, VIDEO,
    },
    rtsp::{with_borrowed_request, Message},
};
use std::{
    ffi::{c_char, c_void, CStr},
    ptr,
};

#[repr(C)]
pub struct Configuration {
    pub target: *const c_char,
    pub host: *const c_char,
    pub session: *const c_char,
    pub major: i32,
    pub client_version: i32,
}

#[repr(C)]
pub struct Operations {
    pub generate_sdp: unsafe extern "C" fn(i32, &mut i32) -> *mut c_char,
    pub free_sdp: unsafe extern "C" fn(*mut c_void),
    pub exchange: unsafe extern "C" fn(*mut Message, *mut Message, bool, &mut i32) -> bool,
}

/// Non-null strings must be valid for the duration of this call. The exchange
/// may read the request and write the response without retaining the request.
#[no_mangle]
pub unsafe extern "C" fn pl_client_rtsp_request(
    step: i32,
    config: &Configuration,
    sequence: &mut i32,
    response: *mut Message,
    ops: &Operations,
    error: &mut i32,
) -> bool {
    *error = -1;
    let method = match step {
        OPTIONS => c"OPTIONS",
        DESCRIBE => c"DESCRIBE",
        AUDIO | VIDEO | CONTROL => c"SETUP",
        ANNOUNCE => c"ANNOUNCE",
        PLAY_ALL | PLAY_VIDEO | PLAY_AUDIO => c"PLAY",
        _ => return false,
    };
    if config.target.is_null() || response.is_null() {
        return false;
    }
    let Some(next) = sequence.checked_add(1) else {
        return false;
    };
    let mut seq_buf = [0; 12];
    let mut version_buf = [0; 12];
    let sequence_str = decimal(*sequence, &mut seq_buf);
    let version_str = decimal(config.client_version, &mut version_buf);
    *sequence = next;
    let target = CStr::from_ptr(config.target);
    let host = optional_string(config.host);
    let session = optional_string(config.session);

    let mut payload_len = 0;
    let mut size_buf = [0; 12];
    let mut payload = ptr::null_mut();
    let new_date = (c"If-Modified-Since", c"Thu, 01 Jan 1970 00:00:00 GMT");
    let extra = match step {
        DESCRIBE => [Some((c"Accept", c"application/sdp")), Some(new_date), None],
        AUDIO | VIDEO | CONTROL => {
            let transport = if config.major >= 6 {
                c"unicast;X-GS-ClientPort=50000-50001"
            } else {
                c" "
            };
            [
                session.map(|id| (c"Session", id)),
                Some((c"Transport", transport)),
                Some(new_date),
            ]
        }
        ANNOUNCE => {
            let Some(id) = session else { return false };
            payload = (ops.generate_sdp)(config.client_version, &mut payload_len);
            if payload.is_null() {
                return false;
            }
            if payload_len < 0 {
                (ops.free_sdp)(payload.cast());
                return false;
            }
            [
                Some((c"Session", id)),
                Some((c"Content-type", c"application/sdp")),
                Some((c"Content-length", decimal(payload_len, &mut size_buf))),
            ]
        }
        PLAY_ALL | PLAY_VIDEO | PLAY_AUDIO => {
            let Some(id) = session else { return false };
            [Some((c"Session", id)), None, None]
        }
        _ => [None; 3],
    };
    let [first, second, third] = extra;
    let fields = [
        Some((c"CSeq", sequence_str)),
        Some((c"X-GS-ClientVersion", version_str)),
        host.map(|host| (c"Host", host)),
        first,
        second,
        third,
    ];
    let accepted = with_borrowed_request(method, target, fields, payload, payload_len, |request| {
        (ops.exchange)(request, response, step == DESCRIBE, error)
    });
    if !payload.is_null() {
        (ops.free_sdp)(payload.cast());
    }
    accepted
}

unsafe fn optional_string<'a>(value: *const c_char) -> Option<&'a CStr> {
    (!value.is_null()).then(|| CStr::from_ptr(value))
}

fn decimal(value: i32, buffer: &mut [u8; 12]) -> &CStr {
    let mut magnitude = value.unsigned_abs();
    let mut start = buffer.len() - 1;
    loop {
        start -= 1;
        buffer[start] = b'0' + (magnitude % 10) as u8;
        magnitude /= 10;
        if magnitude == 0 {
            break;
        }
    }
    if value < 0 {
        start -= 1;
        buffer[start] = b'-';
    }
    CStr::from_bytes_with_nul(&buffer[start..])
        .expect("decimal rendering contains only ASCII digits")
}
