use std::{ffi::c_void, ptr, slice};

// libsoundio's public SoundIoChannelId values. The Windows adapter asserts
// these values against the pinned SDK header when it builds.
const FRONT_LEFT: i32 = 1;
const FRONT_RIGHT: i32 = 2;
const FRONT_CENTER: i32 = 3;
const LFE: i32 = 4;
const BACK_LEFT: i32 = 5;
const BACK_RIGHT: i32 = 6;
const FRONT_LEFT_CENTER: i32 = 7;
const FRONT_RIGHT_CENTER: i32 = 8;
const SIDE_LEFT: i32 = 10;
const SIDE_RIGHT: i32 = 11;

#[no_mangle]
pub unsafe extern "C" fn pl_client_soundio_score(
    layout: *const i32,
    count: usize,
    channels: i32,
) -> i32 {
    let mut score = 50 - (count as i32 - channels).max(0);
    for &id in slice::from_raw_parts(layout, count) {
        if channels >= 2 && matches!(id, FRONT_LEFT | FRONT_RIGHT) {
            score += 2;
        }
        if channels >= 6 {
            score += match id {
                FRONT_CENTER | LFE => 2,
                BACK_LEFT | BACK_RIGHT if channels == 6 => 2,
                SIDE_LEFT | SIDE_RIGHT | BACK_LEFT | BACK_RIGHT => 1,
                _ => 0,
            };
        }
    }
    score
}

#[no_mangle]
pub extern "C" fn pl_client_soundio_source_channel(id: i32, channels: i32) -> i32 {
    let mapped = match (channels, id) {
        (6, SIDE_LEFT) => BACK_LEFT,
        (6, SIDE_RIGHT) => BACK_RIGHT,
        (8, SIDE_LEFT) => FRONT_LEFT_CENTER,
        (8, SIDE_RIGHT) => FRONT_RIGHT_CENTER,
        _ => id,
    };
    if (1..=channels).contains(&mapped) {
        mapped - 1
    } else {
        -1
    }
}

#[no_mangle]
pub extern "C" fn pl_client_soundio_duration(rate: i32, samples: i32) -> f64 {
    if rate < 1000 || samples <= 0 {
        return 0.0;
    }
    f64::from(samples / (rate / 1000)) / 1000.0
}

#[no_mangle]
pub extern "C" fn pl_client_soundio_buffer_packets(duration: f64, wasapi: bool) -> i32 {
    const WASAPI_BUFFER: f64 = 0.015;
    const OTHER_BUFFER: f64 = 0.030;
    let budget = if wasapi { WASAPI_BUFFER } else { OTHER_BUFFER };
    if duration <= 0.0 {
        return 2;
    }
    (budget / duration).ceil().max(2.0) as i32
}

#[no_mangle]
pub extern "C" fn pl_client_soundio_buffer_bytes(wanted: i32, free: i32, frame: i32) -> i32 {
    if frame <= 0 {
        return 0;
    }
    wanted.min(free / frame * frame)
}

#[repr(C)]
pub struct SoundIoChannelArea {
    pub ptr: *mut u8,
    pub step: i32,
}

#[repr(C)]
pub struct SoundIoBuffer {
    pub data: *const u8,
    pub sources: *const i32,
    pub filled_frames: i32,
    pub min_frames: i32,
    pub max_frames: i32,
    pub source_channels: i32,
    pub output_channels: i32,
    pub sample_bytes: i32,
    pub rate: i32,
    pub packet_duration: f64,
}

#[repr(C)]
pub struct SoundIoOps {
    pub begin: unsafe extern "C" fn(*mut c_void, *mut *mut SoundIoChannelArea, *mut i32) -> bool,
    pub end: unsafe extern "C" fn(*mut c_void) -> bool,
}

/// The native stream owns the output areas between begin and end. The source
/// points at a contiguous libsoundio ring buffer read window that remains valid
/// until the caller commits the returned bytes. This callback never allocates.
#[no_mangle]
pub unsafe extern "C" fn pl_client_soundio_write(
    buffer: &SoundIoBuffer,
    ops: &SoundIoOps,
    stream: *mut c_void,
) -> i32 {
    if buffer.source_channels <= 0 || buffer.output_channels <= 0 || buffer.sample_bytes <= 0 {
        return 0;
    }
    let frame_bytes = (buffer.source_channels * buffer.sample_bytes) as usize;
    let sample_bytes = buffer.sample_bytes as usize;
    let sources = slice::from_raw_parts(buffer.sources, buffer.output_channels as usize);
    let rate = f64::from(buffer.rate);
    let max_frames = buffer
        .max_frames
        .min((rate * (buffer.packet_duration * 2.0).max(0.020)) as i32)
        .max(0);
    let mut minimum = buffer
        .min_frames
        .max((rate * buffer.packet_duration) as i32)
        .min(max_frames);
    let mut remaining = buffer.filled_frames.clamp(0, max_frames);
    let mut bytes_read = 0;

    loop {
        let requested = remaining.max(minimum);
        if requested == 0 {
            break;
        }
        let mut actual = requested;
        let mut areas = ptr::null_mut();
        if !(ops.begin)(stream, &mut areas, &mut actual) {
            break;
        }
        if actual <= 0 || actual > requested || areas.is_null() {
            // A successful begin reserves a native buffer even when it offers
            // no frames. Release it once before returning to the device loop.
            (ops.end)(stream);
            break;
        }

        let copied = remaining.min(actual);
        for (out, &source) in sources.iter().enumerate() {
            let area = &*areas.add(out);
            if source < 0 || source >= buffer.source_channels {
                for frame in 0..actual {
                    ptr::write_bytes(
                        area.ptr.offset(frame as isize * area.step as isize),
                        0,
                        sample_bytes,
                    );
                }
                continue;
            }
            let channel = source as usize * sample_bytes;
            for frame in 0..copied {
                let start = buffer
                    .data
                    .add(bytes_read + frame as usize * frame_bytes + channel);
                let target = area.ptr.offset(frame as isize * area.step as isize);
                ptr::copy_nonoverlapping(start, target, sample_bytes);
            }
            for frame in copied..actual {
                ptr::write_bytes(
                    area.ptr.offset(frame as isize * area.step as isize),
                    0,
                    sample_bytes,
                );
            }
        }

        bytes_read += copied as usize * frame_bytes;
        if !(ops.end)(stream) {
            break;
        }
        remaining -= copied;
        minimum = (minimum - actual).max(0);
    }
    bytes_read as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Device {
        area: SoundIoChannelArea,
        frames: i32,
        ends: u32,
    }

    unsafe extern "C" fn begin(
        device: *mut c_void,
        areas: *mut *mut SoundIoChannelArea,
        frames: *mut i32,
    ) -> bool {
        let device = &mut *device.cast::<Device>();
        *areas = &mut device.area;
        *frames = device.frames;
        true
    }

    unsafe extern "C" fn end(device: *mut c_void) -> bool {
        (*device.cast::<Device>()).ends += 1;
        true
    }

    #[test]
    fn unavailable_channel_is_silent_and_empty_device_write_terminates() {
        let pcm = [5u8, 6, 7, 8];
        let mapping = [pl_client_soundio_source_channel(0, 1)];
        assert_eq!(mapping, [-1]);
        let buffer = SoundIoBuffer {
            data: pcm.as_ptr(),
            sources: mapping.as_ptr(),
            filled_frames: 1,
            min_frames: 1,
            max_frames: 1,
            source_channels: 1,
            output_channels: 1,
            sample_bytes: 4,
            rate: 48_000,
            packet_duration: 0.005,
        };
        let ops = SoundIoOps { begin, end };
        let mut output = [0xffu8; 4];
        let mut device = Device {
            area: SoundIoChannelArea {
                ptr: output.as_mut_ptr(),
                step: 4,
            },
            frames: 1,
            ends: 0,
        };
        let context = (&mut device as *mut Device).cast();
        assert_eq!(
            unsafe { pl_client_soundio_write(&buffer, &ops, context) },
            4
        );
        assert_eq!(output, [0; 4]);
        assert_eq!(device.ends, 1);

        device.frames = 0;
        assert_eq!(
            unsafe { pl_client_soundio_write(&buffer, &ops, context) },
            0
        );
        assert_eq!(device.ends, 2);
    }
}
