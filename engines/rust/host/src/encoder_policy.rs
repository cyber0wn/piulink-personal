use crate::codec_support::CodecSupport;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    Avc,
    Hevc,
    Av1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    Nvenc,
    QuickSync,
    AmdVce,
    MediaFoundation,
    Software,
}

impl Backend {
    pub const ORDER: [Self; 5] = [
        Self::Nvenc,
        Self::QuickSync,
        Self::AmdVce,
        Self::MediaFoundation,
        Self::Software,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Nvenc => "nvenc",
            Self::QuickSync => "quicksync",
            Self::AmdVce => "amdvce",
            Self::MediaFoundation => "mediafoundation",
            Self::Software => "software",
        }
    }
}

const fn amf_version(release: u16) -> u64 {
    (1 << 48) | (4 << 32) | ((release as u64) << 16)
}

pub(crate) fn windows_hardware_profile_allowed(
    backend: Backend,
    codec: Codec,
    main10: bool,
    chroma444: bool,
    amf_runtime_version: Option<u64>,
) -> bool {
    match (backend, amf_runtime_version) {
        (Backend::QuickSync, _) => !chroma444 || codec == Codec::Hevc,
        (Backend::AmdVce, Some(version)) => {
            (codec != Codec::Av1 || version >= amf_version(30))
                && (!main10 || version >= amf_version(23))
        }
        _ => true,
    }
}

#[derive(Default, Clone, Copy)]
pub struct Probe {
    pub avc: bool,
    pub hevc: i32,
    pub av1: i32,
    pub yuv444: [bool; 3],
    pub yuv444_10: [bool; 3],
    pub invalidate: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    pub backend: Backend,
    pub support: CodecSupport,
}

pub fn select(
    preferred: Option<&str>,
    hevc: i32,
    av1: i32,
    mut probe: impl FnMut(Backend) -> Probe,
) -> Option<Selection> {
    let mut cached = [None; Backend::ORDER.len()];
    let mut test = |(index, backend): (usize, Backend)| {
        (
            *cached[index].get_or_insert_with(|| probe(backend)),
            backend,
        )
    };
    let order = Backend::ORDER.into_iter().enumerate();
    let explicit = order
        .clone()
        .find(|(_, backend)| Some(backend.name()) == preferred)
        .map(&mut test)
        .filter(|(caps, _)| caps.avc);
    let selected = explicit
        .or_else(|| {
            if hevc < 2 && av1 < 2 {
                return None;
            }
            order.clone().map(&mut test).find(|(caps, _)| {
                caps.avc && (hevc < 2 || caps.hevc >= hevc) && (av1 < 2 || caps.av1 >= av1)
            })
        })
        .or_else(|| order.map(test).find(|(caps, _)| caps.avc));
    let (caps, backend) = selected?;
    let mode = |requested: i32, available: i32| {
        if requested == 0 || (requested >= 2 && requested > available) {
            available.max(1)
        } else {
            requested
        }
    };
    let hevc = mode(hevc, caps.hevc);
    let av1 = mode(av1, caps.av1);
    Some(Selection {
        backend,
        support: CodecSupport {
            hevc,
            av1,
            yuv444: caps.yuv444,
            yuv444_10: [
                false,
                caps.yuv444[1] && caps.yuv444_10[1],
                caps.yuv444[2] && caps.yuv444_10[2],
            ],
            invalidate: caps.invalidate,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_hardware_profile_limits_match_known_driver_versions() {
        let allowed = |backend, codec, main10, chroma444, version| {
            windows_hardware_profile_allowed(backend, codec, main10, chroma444, version)
        };
        for codec in [Codec::Avc, Codec::Hevc, Codec::Av1] {
            for main10 in [false, true] {
                assert!(allowed(Backend::QuickSync, codec, main10, false, None));
                assert_eq!(
                    allowed(Backend::QuickSync, codec, main10, true, None),
                    codec == Codec::Hevc
                );
                // An unavailable runtime query leaves the real encoder probe in control.
                assert!(allowed(Backend::AmdVce, codec, main10, false, None));
            }
        }
        for version in [amf_version(30) - 1, amf_version(30)] {
            for main10 in [false, true] {
                assert_eq!(
                    allowed(Backend::AmdVce, Codec::Av1, main10, false, Some(version)),
                    version == amf_version(30)
                );
            }
        }
        for version in [amf_version(23) - 1, amf_version(23)] {
            assert!(allowed(Backend::AmdVce, Codec::Hevc, false, false, Some(version)));
            assert_eq!(
                allowed(Backend::AmdVce, Codec::Hevc, true, false, Some(version)),
                version == amf_version(23)
            );
            assert!(allowed(Backend::Nvenc, Codec::Hevc, true, true, Some(version)));
        }
    }
}
