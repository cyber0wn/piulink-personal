use std::ffi::{c_char, CStr};

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpusConfiguration {
    pub sample_rate: i32,
    pub channel_count: i32,
    pub streams: i32,
    pub coupled_streams: i32,
    pub samples_per_frame: i32,
    pub mapping: [u8; 8],
}

impl OpusConfiguration {
    const EMPTY: Self = Self {
        sample_rate: 48000,
        channel_count: 0,
        streams: 0,
        coupled_streams: 0,
        samples_per_frame: 0,
        mapping: [0; 8],
    };

    fn parse(&mut self, value: &[u8], channels: usize) -> Result<(), i32> {
        fn digit(value: Option<&u8>, error: i32) -> Result<u8, i32> {
            value
                .filter(|byte| byte.is_ascii_digit())
                .map(|byte| byte - b'0')
                .ok_or(error)
        }

        self.channel_count = channels as i32;
        self.streams = i32::from(digit(value.first(), -1)?);
        self.coupled_streams = i32::from(digit(value.get(1), -2)?);
        for (index, channel) in self.mapping[..channels].iter_mut().enumerate() {
            *channel = digit(value.get(index + 2), -3)?;
        }
        Ok(())
    }
}

fn parse(
    payload: &[u8],
    channels: i32,
    normal: &mut OpusConfiguration,
    high: &mut OpusConfiguration,
    high_supported: &mut bool,
) -> Result<(), i32> {
    match channels {
        2 => {
            normal.channel_count = 2;
            normal.streams = 1;
            normal.coupled_streams = 1;
            normal.mapping[1] = 1;
            return Ok(());
        }
        1..=8 => {}
        _ => return Err(-4),
    }

    let channels = channels as usize;
    let mut prefix = *b"a=fmtp:97 surround-params=0";
    *prefix.last_mut().unwrap() += channels as u8;
    let find_value = |bytes: &[u8]| {
        bytes
            .windows(prefix.len())
            .position(|window| window == prefix)
            .map(|index| index + prefix.len())
    };
    if let Some(start) = find_value(payload) {
        let value = &payload[start..];
        normal.parse(value, channels)?;
        // The normal GameStream mapping lists LFE last. The renderer expects it after C.
        if matches!(channels, 6 | 8) {
            normal.mapping[3..channels].rotate_right(1);
        }
        if let Some(start) = find_value(value) {
            high.parse(&value[start..], channels)?;
            *high_supported = true;
        }
    } else if channels == 6 {
        normal.channel_count = 6;
        normal.streams = 4;
        normal.coupled_streams = 2;
        normal.mapping[..6].copy_from_slice(&[0, 4, 1, 5, 2, 3]);
    } else {
        return Err(-4);
    }
    Ok(())
}

/// The payload must be a NUL-terminated RTSP body or null. The distinct
/// output pointers must be writable for their respective C ABI types.
#[no_mangle]
pub unsafe extern "C" fn pl_client_opus_sdp(
    payload: *const c_char,
    channels: i32,
    normal: &mut OpusConfiguration,
    high: &mut OpusConfiguration,
    high_supported: &mut bool,
) -> i32 {
    *normal = OpusConfiguration::EMPTY;
    *high = OpusConfiguration::EMPTY;
    *high_supported = false;
    let bytes = if payload.is_null() || channels == 2 {
        &[]
    } else {
        CStr::from_ptr(payload).to_bytes()
    };
    parse(bytes, channels, normal, high, high_supported)
        .err()
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn negotiate(
        payload: &CStr,
        channels: i32,
    ) -> (i32, OpusConfiguration, OpusConfiguration, bool) {
        let mut normal = OpusConfiguration::EMPTY;
        let mut high = OpusConfiguration::EMPTY;
        let mut high_supported = false;
        let result = unsafe {
            pl_client_opus_sdp(
                payload.as_ptr(),
                channels,
                &mut normal,
                &mut high,
                &mut high_supported,
            )
        };
        (result, normal, high, high_supported)
    }

    #[test]
    fn keeps_stereo_and_legacy_surround_defaults() {
        let (result, stereo, _, high_supported) = negotiate(c"", 2);
        assert_eq!(result, 0);
        assert_eq!(
            (
                stereo.sample_rate,
                stereo.channel_count,
                stereo.streams,
                stereo.coupled_streams
            ),
            (48000, 2, 1, 1)
        );
        assert_eq!(&stereo.mapping[..2], &[0, 1]);
        assert!(!high_supported);

        let (result, surround, _, high_supported) = negotiate(c"", 6);
        assert_eq!(result, 0);
        assert_eq!((surround.streams, surround.coupled_streams), (4, 2));
        assert_eq!(&surround.mapping[..6], &[0, 4, 1, 5, 2, 3]);
        assert!(!high_supported);
    }

    #[test]
    fn reads_both_surround_modes_and_reorders_only_normal_mapping() {
        let (result, normal, high, high_supported) = negotiate(
            c"a=fmtp:97 surround-params=642012345\r\na=fmtp:97 surround-params=660543210\r\n",
            6,
        );
        assert_eq!(result, 0);
        assert_eq!(&normal.mapping[..6], &[0, 1, 2, 5, 3, 4]);
        assert_eq!(&high.mapping[..6], &[5, 4, 3, 2, 1, 0]);
        assert!(high_supported);
    }

    #[test]
    fn rejects_truncated_surround_mapping() {
        let (result, _, _, high_supported) = negotiate(c"a=fmtp:97 surround-params=642012", 6);
        assert_eq!(result, -3);
        assert!(!high_supported);
    }
}
