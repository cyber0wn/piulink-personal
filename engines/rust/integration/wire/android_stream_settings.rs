#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StreamMode {
    pub width: i32,
    pub height: i32,
    pub fps: i32,
}

const MAX_CHOICES: usize = 12;

fn choices(
    current: StreamMode,
    frame_rates: bool,
    output: &mut [StreamMode; MAX_CHOICES],
) -> usize {
    if current.width <= 0 || current.height <= 0 || current.fps <= 0 {
        return 0;
    }
    let long_edge = current.width.max(current.height);
    let (mut values, count) = if frame_rates {
        ([24, 30, 45, 60, 90, 120, 144, 165, 180, 200, 240, current.fps], MAX_CHOICES)
    } else {
        ([1280, 1920, 2560, 3840, long_edge, 0, 0, 0, 0, 0, 0, 0], 5)
    };
    let values = &mut values[..count];
    values.sort_unstable();
    let mut output_count = 0;
    let mut previous = 0;
    for &value in values.iter() {
        if value == previous {
            continue;
        }
        previous = value;
        let mode = if frame_rates {
            StreamMode {
                fps: value,
                ..current
            }
        } else {
            let scale = value as f32 / long_edge as f32;
            let even = |size: i32| ((size as f32 * scale / 2.0).round() as i32).saturating_mul(2);
            StreamMode {
                width: even(current.width),
                height: even(current.height),
                ..current
            }
        };
        output[output_count] = mode;
        output_count += 1;
    }
    output_count
}

/// # Safety
/// Output points to space for twelve writable, aligned StreamMode values.
#[no_mangle]
pub unsafe extern "C" fn pl_android_stream_mode_choices(
    width: i32,
    height: i32,
    fps: i32,
    frame_rates: bool,
    output: *mut [StreamMode; MAX_CHOICES],
) -> i32 {
    let Some(output) = output.as_mut() else {
        return 0;
    };
    choices(StreamMode { width, height, fps }, frame_rates, output) as i32
}

/// Status for a manual bitrate request. A positive but different acknowledgement may belong
/// to an older adaptive request, so only an exact rate confirms this request.
#[no_mangle]
pub extern "C" fn pl_android_stream_bitrate_status(target: i32, ack: i32, elapsed_ms: i64) -> i32 {
    if ack == target && target > 0 {
        1
    } else if ack == 0 || elapsed_ms >= 10_000 {
        -1
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_current_size_and_unique_sorted_rates() {
        let current = StreamMode {
            width: 2560,
            height: 1600,
            fps: 120,
        };
        let mut out = [StreamMode::default(); MAX_CHOICES];
        assert_eq!(choices(current, false, &mut out), 4);
        assert_eq!(
            out[0],
            StreamMode {
                width: 1280,
                height: 800,
                fps: 120
            }
        );
        assert_eq!(out[2], current);
        assert_eq!(choices(current, true, &mut out), 11);
        assert_eq!(out[5], current);
        assert_eq!(out.map(|mode| mode.fps)[6..11], [144, 165, 180, 200, 240]);
    }

    #[test]
    fn matches_java_rounding_and_keeps_portrait_mode() {
        let current = StreamMode {
            width: 1080,
            height: 2400,
            fps: 50,
        };
        let mut out = [StreamMode::default(); MAX_CHOICES];
        assert_eq!(choices(current, false, &mut out), 5);
        assert_eq!((out[0].width, out[0].height), (576, 1280));
        assert_eq!(out[2], current);
        assert_eq!(choices(current, true, &mut out), 12);
        assert_eq!(out[3].fps, 50);
        assert_eq!(choices(StreamMode::default(), false, &mut out), 0);
    }

    #[test]
    fn only_confirms_the_requested_bitrate() {
        assert_eq!(pl_android_stream_bitrate_status(8_000, -1, 100), 0);
        assert_eq!(pl_android_stream_bitrate_status(8_000, 5_000, 500), 0);
        assert_eq!(pl_android_stream_bitrate_status(8_000, 8_000, 500), 1);
        assert_eq!(pl_android_stream_bitrate_status(8_000, 0, 500), -1);
        assert_eq!(pl_android_stream_bitrate_status(8_000, -1, 10_000), -1);
    }
}
