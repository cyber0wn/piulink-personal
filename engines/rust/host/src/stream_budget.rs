use crate::announce::{pl_announced_bitrate, Offer};
use std::fmt::Write;

pub const DEFAULT_FEC_PERCENT: u32 = 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioLayout {
    pub channels: u8,
    pub streams: u8,
    pub coupled: u8,
    pub mapping: [u8; 8],
}

impl AudioLayout {
    pub(crate) fn standard(channels: u8, high: bool) -> Option<(Self, i32)> {
        let (streams, coupled, bitrate) = match (channels, high) {
            (2, false) => (1, 1, 96_000),
            (2, true) => (1, 1, 512_000),
            (6, false) => (4, 2, 256_000),
            (6, true) => (6, 0, 1_536_000),
            (8, false) => (5, 3, 450_000),
            (8, true) => (8, 0, 2_048_000),
            _ => return None,
        };
        Some((
            Self {
                channels,
                streams,
                coupled,
                mapping: [0, 1, 2, 3, 4, 5, 6, 7],
            },
            bitrate,
        ))
    }

    pub fn custom(value: &str) -> Option<Self> {
        let layout = Self::parse_custom(value)?;
        // The wire format permits repeated channels. The bundled Opus
        // multistream encoder requires all coded channels to have an input.
        let mapped = layout.mapping[..usize::from(layout.channels)]
            .iter()
            .fold(0u16, |bits, channel| bits | (1 << channel));
        (layout.coupled <= layout.streams && mapped.count_ones() == u32::from(layout.channels))
            .then_some(layout)
    }

    fn parse_custom(value: &str) -> Option<Self> {
        let bytes = value.as_bytes();
        if !(9..=11).contains(&bytes.len()) || !bytes.iter().all(u8::is_ascii_digit) {
            return None;
        }
        let channels = bytes[0] - b'0';
        let streams = bytes[1] - b'0';
        let coupled = bytes[2] - b'0';
        if !matches!(channels, 6 | 8)
            || bytes.len() != 3 + usize::from(channels)
            || streams + coupled != channels
        {
            return None;
        }
        let mut mapping = [0; 8];
        for (channel, digit) in mapping.iter_mut().zip(&bytes[3..]) {
            *channel = digit - b'0';
            if *channel >= channels {
                return None;
            }
        }
        Some(Self {
            channels,
            streams,
            coupled,
            mapping,
        })
    }

    fn describe(self, high: bool, sdp: &mut String) {
        let mut mapping = self.mapping;
        // Moonlight rotates from index 3 to the last channel when parsing normal quality.
        if !high && self.channels > 2 {
            mapping[3..usize::from(self.channels)].rotate_left(1);
        }
        write!(
            sdp,
            "a=fmtp:97 surround-params={}{}{}",
            self.channels, self.streams, self.coupled
        )
        .unwrap();
        sdp.extend(
            mapping[..usize::from(self.channels)]
                .iter()
                .map(|n| char::from(b'0' + n)),
        );
        sdp.push('\n');
    }

    pub fn describe_all(custom: Option<Self>, sdp: &mut String) {
        if let Some(layout) = custom {
            layout.describe(false, sdp);
            layout.describe(true, sdp);
        }
        for channels in [2, 6, 8] {
            for high in [false, true] {
                Self::standard(channels, high)
                    .unwrap()
                    .0
                    .describe(high, sdp);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_or_incomplete_custom_maps_fall_back_to_standard_layouts() {
        for params in [
            "",
            "642",
            "642012346",
            "624012345",
            "64201234x",
            "642012345\r\n",
            "8530123456",
        ] {
            assert!(AudioLayout::custom(params).is_none(), "unexpectedly accepted {params:?}");
        }
        assert!(AudioLayout::custom("642543210").is_some());
        assert!(AudioLayout::custom("85376543210").is_some());
    }

    #[test]
    fn sunshine_wire_layouts_fall_back_when_the_opus_encoder_cannot_use_them() {
        for params in ["642012344", "85301234555", "624012345"] {
            assert!(AudioLayout::parse_custom(params).is_some(), "{params}");
            let selected = AudioLayout::custom(params);
            assert!(selected.is_none(), "{params}");
            let mut sdp = String::new();
            AudioLayout::describe_all(selected, &mut sdp);
            assert!(!sdp.contains(params));
            assert!(sdp.contains("a=fmtp:97 surround-params=642012453\n"));
        }
    }
}

pub struct StreamBudget {
    pub video_kbps: i64,
    pub audio_bps: i32,
    pub layout: AudioLayout,
}

impl StreamBudget {
    pub fn from_offer(
        offer: &Offer,
        host: Option<&str>,
        custom: Option<AudioLayout>,
        fec_percentage: u32,
    ) -> Option<Self> {
        if !(1..=255).contains(&fec_percentage) {
            return None;
        }
        let channels = u8::try_from(offer.channels).ok()?;
        let high = if channels == 2 {
            host.map_or(offer.quality != 0, |h| !h.contains("0.0.0.0"))
        } else {
            offer.quality != 0
        };
        let (standard, audio_bps) = AudioLayout::standard(channels, high)?;
        let layout = custom
            .filter(|layout| layout.channels == channels)
            .unwrap_or(standard);
        let video_kbps = if offer.configured == 0 {
            offer.bitrate
        } else {
            i64::from(pl_announced_bitrate(
                offer.configured,
                fec_percentage as i32,
                high,
                i32::from(channels),
            ))
        };
        Some(Self {
            video_kbps,
            audio_bps,
            layout,
        })
    }
}
