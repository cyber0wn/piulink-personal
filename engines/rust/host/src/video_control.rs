// A replacement encoder restarts its timestamps, while RTP frame numbers
// continue for the lifetime of the stream.
#[derive(Clone, Copy, Debug)]
pub struct SentPictures {
    first_wire: u32,
    pub wire: u32,
    local: u64,
}

impl SentPictures {
    pub fn record(previous: Option<Self>, wire: u32, local: u64) -> Self {
        let first_wire = previous
            .filter(|p| {
                wire > p.wire && local.checked_sub(p.local) == Some(u64::from(wire - p.wire))
            })
            .map_or(wire, |p| p.first_wire);
        Self {
            first_wire,
            wire,
            local,
        }
    }
    pub fn encoder_range(self, first: i64, last: i64) -> Option<(u64, u64)> {
        let (first, last) = (u32::try_from(first).ok()?, u32::try_from(last).ok()?);
        if first < self.first_wire || first > last || last > self.wire {
            return None;
        }
        Some((
            self.local - u64::from(self.wire - first),
            self.local - u64::from(self.wire - last),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_requests_do_not_consume_the_bitrate_query() {
        assert_eq!(extension(2, 2), Some(Extension::CurrentBitrate));
        for operation in [2, 4] {
            assert_eq!(
                extension(operation, 0),
                Some(Extension::CursorHidden(false))
            );
            assert_eq!(extension(operation, 1), Some(Extension::CursorHidden(true)));
        }
        assert_eq!(extension(4, 2), None);
    }
    #[test]
    fn lost_ranges_cannot_cross_encoder_generations_or_unsent_pictures() {
        let first = SentPictures::record(None, 101, 4);
        let current = SentPictures::record(Some(first), 105, 8);
        assert_eq!(current.encoder_range(101, 104), Some((4, 7)));
        for (f, l) in [(-1, 104), (100, 103), (105, 104), (105, 106)] {
            assert_eq!(current.encoder_range(f, l), None);
        }
        let next = SentPictures::record(Some(current), 106, 10);
        assert_eq!(next.encoder_range(105, 106), None);
        assert_eq!(next.encoder_range(106, 106), Some((10, 10)));
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VideoRequest {
    Keyframe,
    Invalidate { first: i64, last: i64 },
    Extension { operation: u32, value: u32 },
}

#[derive(Debug, PartialEq, Eq)]
pub enum Extension {
    Reply(u32),
    Capabilities,
    CurrentBitrate,
    CursorHidden(bool),
    Change(RateRequest),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RateRequest {
    Manual(u32),
    Adaptive(bool),
}

impl RateRequest {
    pub fn operation(self) -> u32 {
        match self {
            Self::Manual(_) => 1,
            Self::Adaptive(_) => 3,
        }
    }
    pub fn confirmed(self) -> u32 {
        match self {
            Self::Manual(kbps) => kbps,
            Self::Adaptive(on) => 1 + u32::from(on),
        }
    }
}

pub fn extension(operation: u32, value: u32) -> Option<Extension> {
    match (operation, value) {
        (0, _) => Some(Extension::Capabilities),
        (1, 500..=150_000) => Some(Extension::Change(RateRequest::Manual(value))),
        (3, 0 | 1) => Some(Extension::Change(RateRequest::Adaptive(value == 1))),
        (2, 2) => Some(Extension::CurrentBitrate),
        // Qt uses a separate operation because it queries the bitrate on 2
        // while its cursor negotiation can be active.
        (2 | 4, 0 | 1) => Some(Extension::CursorHidden(value == 1)),
        (1, _) => Some(Extension::Reply(0)),
        _ => None,
    }
}

impl VideoRequest {
    // The client may append a third 64-bit field to the invalidation range.
    pub fn decode(kind: u16, payload: &[u8]) -> Option<Self> {
        match kind {
            0x55a0 if payload.len() == 8 => Some(Self::Extension {
                operation: u32::from_le_bytes(payload[..4].try_into().ok()?),
                value: u32::from_le_bytes(payload[4..].try_into().ok()?),
            }),
            0x0302 => Some(Self::Keyframe),
            0x0301 => Some(Self::Invalidate {
                first: i64::from_le_bytes(payload.get(..8)?.try_into().ok()?),
                last: i64::from_le_bytes(payload.get(8..16)?.try_into().ok()?),
            }),
            _ => None,
        }
    }
}
