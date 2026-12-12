use super::ccd;
use anyhow::{ensure, Context, Result};
use std::mem::size_of;
use windows_sys::Win32::{
    Devices::Display::*, Foundation::{ERROR_GEN_FAILURE, LUID}, Graphics::Gdi::DISPLAYCONFIG_COLOR_ENCODING,
    System::SystemInformation::OSVERSIONINFOW,
};

// Windows SDK 26100 wingdi.h. These two newer packets are not in windows-sys 0.61.
const GET_ADVANCED_COLOR_INFO_2: DISPLAYCONFIG_DEVICE_INFO_TYPE = 15;
const SET_HDR_STATE: DISPLAYCONFIG_DEVICE_INFO_TYPE = 16;

#[repr(C)]
struct AdvancedColorInfo2 {
    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
    flags: u32,
    color_encoding: DISPLAYCONFIG_COLOR_ENCODING,
    bits_per_channel: u32,
    active_color_mode: i32,
}

#[repr(C)]
struct SetHdrState {
    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
    flags: u32,
}

#[link(name = "ntdll")]
extern "system" {
    fn RtlGetVersion(version: *mut OSVERSIONINFOW) -> i32;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HdrApi {
    AdvancedColor,
    DedicatedHdr,
}

impl HdrApi {
    pub(crate) fn current() -> Result<Self> {
        let mut version = OSVERSIONINFOW::default();
        version.dwOSVersionInfoSize = size_of::<OSVERSIONINFOW>() as u32;
        let status = unsafe { RtlGetVersion(&mut version) };
        ensure!(
            status == 0,
            "Windows version query failed with NTSTATUS {status:#x}"
        );
        Ok(Self::for_version(
            version.dwMajorVersion,
            version.dwMinorVersion,
            version.dwBuildNumber,
        ))
    }

    fn for_version(major: u32, minor: u32, build: u32) -> Self {
        if (major, minor, build) >= (10, 0, 26100) {
            Self::DedicatedHdr
        } else {
            Self::AdvancedColor
        }
    }

    fn state(self, flags: u32) -> Option<bool> {
        let (supported, enabled) = match self {
            Self::AdvancedColor => (0x01, 0x02),
            Self::DedicatedHdr => (0x10, 0x20),
        };
        (flags & supported != 0).then_some(flags & enabled != 0)
    }

    fn read(self, target: &ActiveTarget) -> Result<Option<bool>> {
        let flags = match self {
            Self::AdvancedColor => {
                let mut info = DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO::default();
                info.header = target.header::<DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO>(
                    DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO,
                );
                ccd::sdk(unsafe { DisplayConfigGetDeviceInfo(&mut info.header) })
                    .context("querying Windows advanced color state")?;
                unsafe { info.Anonymous.value }
            }
            Self::DedicatedHdr => {
                let mut info = AdvancedColorInfo2 {
                    header: target.header::<AdvancedColorInfo2>(GET_ADVANCED_COLOR_INFO_2),
                    flags: 0,
                    color_encoding: 0,
                    bits_per_channel: 0,
                    active_color_mode: 0,
                };
                ccd::sdk(unsafe { DisplayConfigGetDeviceInfo(&mut info.header) })
                    .context("querying Windows desktop HDR state")?;
                info.flags
            }
        };
        Ok(self.state(flags))
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ActiveTarget {
    pub(crate) source_name: String,
    pub(crate) source: [u32; 3],
    pub(crate) target: [u32; 3],
    pub(crate) monitor_path: String,
}

impl ActiveTarget {
    fn header<T>(
        &self,
        operation: DISPLAYCONFIG_DEVICE_INFO_TYPE,
    ) -> DISPLAYCONFIG_DEVICE_INFO_HEADER {
        DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: operation,
            size: size_of::<T>() as u32,
            adapterId: LUID {
                LowPart: self.target[0],
                HighPart: self.target[1] as i32,
            },
            id: self.target[2],
        }
    }

    fn same_route(&self, current: &Self) -> bool {
        self.source == current.source
            && self.target == current.target
            && self.source_name.eq_ignore_ascii_case(&current.source_name)
            && self
                .monitor_path
                .eq_ignore_ascii_case(&current.monitor_path)
    }

    fn require_active(&self) -> Result<()> {
        ensure!(
            active_targets(&self.source_name)?
                .iter()
                .any(|target| self.same_route(target)),
            "the HDR display route changed"
        );
        Ok(())
    }

    pub(crate) fn state(&self) -> Result<Option<bool>> {
        self.require_active()?;
        HdrApi::current()?.read(self)
    }

    /// Records recovery before calling Windows and reports whether the setter may have written.
    pub(crate) fn set_state_with(
        &self,
        expected: bool,
        desired: bool,
        record_attempt: impl FnOnce() -> Result<()>,
    ) -> (bool, Result<()>) {
        let prepare = || -> Result<Option<SetHdrState>> {
            ccd::validate_current_database()?;
            self.require_active()?;
            let api = HdrApi::current()?;
            let current = api
                .read(self)?
                .context("the selected display does not support HDR")?;
            ensure!(
                current == expected,
                "the display HDR setting changed before applying"
            );
            if current == desired {
                return Ok(None);
            }
            record_attempt()?;
            // Preparing the durable record can take time. Recheck the route
            // and baseline immediately before handing the packet to Windows.
            self.require_active()?;
            ensure!(
                api.read(self)? == Some(expected),
                "the display HDR setting changed during preparation"
            );
            let operation = match api {
                HdrApi::AdvancedColor => DISPLAYCONFIG_DEVICE_INFO_SET_ADVANCED_COLOR_STATE,
                HdrApi::DedicatedHdr => SET_HDR_STATE,
            };
            Ok(Some(SetHdrState {
                header: self.header::<SetHdrState>(operation),
                flags: u32::from(desired),
            }))
        };
        match prepare() {
            Ok(Some(packet)) => {
                let code = unsafe { DisplayConfigSetDeviceInfo(&packet.header) };
                let result = confirm_write(code, desired, self.state()).with_context(|| {
                    match packet.header.r#type {
                        SET_HDR_STATE => "setting Windows desktop HDR state",
                        _ => "setting Windows advanced color state",
                    }
                });
                (true, result)
            }
            Ok(None) => (false, Ok(())),
            Err(error) => (false, Err(error)),
        }
    }
}

fn confirm_write(code: i32, desired: bool, observed: Result<Option<bool>>) -> Result<()> {
    // The Sandbox display driver can apply a setting while returning ERROR_GEN_FAILURE.
    // Only accept this status if a fresh read confirms it on the exact same route.
    if code == ERROR_GEN_FAILURE as i32
        && observed.as_ref().is_ok_and(|state| *state == Some(desired))
    {
        eprintln!("Windows HDR write returned error 31. Readback confirmed the requested state");
        return Ok(());
    }
    ccd::sdk(code)?;
    ensure!(observed? == Some(desired), "Windows did not apply the requested HDR state");
    Ok(())
}

fn active_target(
    path: &DISPLAYCONFIG_PATH_INFO,
    source_name: String,
    monitor_path: String,
) -> ActiveTarget {
    ActiveTarget {
        source_name,
        source: ccd::identity(path.sourceInfo.adapterId, path.sourceInfo.id),
        target: ccd::identity(path.targetInfo.adapterId, path.targetInfo.id),
        monitor_path,
    }
}

/// A persisted monitor interface path can outlive the source name and CCD IDs.
pub(crate) fn active_target_by_monitor_path(identity: &str) -> Result<Option<ActiveTarget>> {
    ensure!(
        !identity.is_empty(),
        "the saved HDR target has no monitor path"
    );
    let (paths, _) = ccd::query(QDC_ONLY_ACTIVE_PATHS)?;
    let mut matched = None;
    for path in paths
        .iter()
        .filter(|path| path.targetInfo.targetAvailable != 0)
    {
        let monitor = ccd::monitor_path(path)?;
        if monitor.eq_ignore_ascii_case(identity) {
            ensure!(matched.is_none(), "the saved HDR monitor path is ambiguous");
            matched = Some(active_target(path, ccd::source_name(path)?, monitor));
        }
    }
    Ok(matched)
}

/// Returns the active targets driven by one CCD source, including clone targets.
pub(crate) fn active_targets(source_name: &str) -> Result<Vec<ActiveTarget>> {
    ensure!(!source_name.is_empty(), "the HDR capture source is empty");
    let (paths, _) = ccd::query(QDC_ONLY_ACTIVE_PATHS)?;
    let mut targets: Vec<ActiveTarget> = Vec::new();
    for path in paths
        .iter()
        .filter(|path| path.targetInfo.targetAvailable != 0)
    {
        let source = ccd::source_name(path)?;
        if !source.eq_ignore_ascii_case(source_name) {
            continue;
        }
        let target = active_target(path, source, ccd::monitor_path(path)?);
        ensure!(
            !target.monitor_path.is_empty(),
            "the HDR target has no stable monitor path"
        );
        ensure!(
            !targets.iter().any(|previous| {
                previous.source != target.source
                    || previous.target == target.target
                    || previous
                        .monitor_path
                        .eq_ignore_ascii_case(&target.monitor_path)
            }),
            "the HDR capture source has an ambiguous monitor path"
        );
        targets.push(target);
    }
    Ok(targets)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::offset_of;

    #[test]
    fn general_failure_is_accepted_only_when_the_same_target_reads_back_the_request() {
        let general_failure = ERROR_GEN_FAILURE as i32;
        assert!(confirm_write(general_failure, true, Ok(Some(true))).is_ok());
        assert!(confirm_write(general_failure, false, Ok(Some(false))).is_ok());
        assert!(confirm_write(general_failure, true, Ok(Some(false))).is_err());
        assert!(confirm_write(general_failure, true, Ok(None)).is_err());
        assert!(confirm_write(general_failure, true, Err(anyhow::anyhow!("route changed"))).is_err());
        assert!(confirm_write(5, true, Ok(Some(true))).is_err());
        assert!(confirm_write(0, true, Ok(Some(false))).is_err());
    }

    #[test]
    fn packet_sizes_and_offsets_match_windows_sdk_26100() {
        assert_eq!(size_of::<DISPLAYCONFIG_DEVICE_INFO_HEADER>(), 20);
        assert_eq!(size_of::<DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO>(), 32);
        assert_eq!(size_of::<AdvancedColorInfo2>(), 36);
        assert_eq!(offset_of!(AdvancedColorInfo2, flags), 20);
        assert_eq!(offset_of!(AdvancedColorInfo2, active_color_mode), 32);
        assert_eq!(size_of::<DISPLAYCONFIG_SET_ADVANCED_COLOR_STATE>(), 24);
        assert_eq!(size_of::<SetHdrState>(), 24);
        assert_eq!(offset_of!(SetHdrState, flags), 20);
    }

    #[test]
    fn modern_hdr_queries_do_not_confuse_wide_gamut_with_hdr() {
        assert_eq!(HdrApi::for_version(10, 0, 26099), HdrApi::AdvancedColor);
        assert_eq!(HdrApi::for_version(10, 0, 26100), HdrApi::DedicatedHdr);
        assert_eq!(HdrApi::for_version(10, 0, 26200), HdrApi::DedicatedHdr);
        assert_eq!(HdrApi::for_version(6, 3, 99999), HdrApi::AdvancedColor);
        let legacy = HdrApi::AdvancedColor;
        assert_eq!(legacy.state(0x02), None);
        assert_eq!(legacy.state(0x01), Some(false));
        assert_eq!(legacy.state(0x03), Some(true));
        let modern = HdrApi::DedicatedHdr;
        assert_eq!(modern.state(0xc3), None);
        assert_eq!(modern.state(0xd2), Some(false));
        assert_eq!(modern.state(0x30), Some(true));
    }

    #[test]
    fn target_reuse_and_path_changes_do_not_match_the_original_route() {
        let target = ActiveTarget {
            source_name: r"\\.\DISPLAY1".into(),
            source: [1, 0, 2],
            target: [1, 0, 7],
            monitor_path: r"\\?\DISPLAY#TEST".into(),
        };
        let header = target.header::<SetHdrState>(SET_HDR_STATE);
        assert_eq!(header.r#type, 16);
        assert_eq!(header.size, 24);
        assert_eq!(ccd::identity(header.adapterId, header.id), target.target);
        assert_ne!(ccd::identity(header.adapterId, header.id), target.source);
        let mut current = target.clone();
        current.monitor_path.make_ascii_lowercase();
        current.source_name.make_ascii_lowercase();
        assert!(target.same_route(&current));
        current.target[2] += 1;
        assert!(!target.same_route(&current));
        current = target.clone();
        current.source[0] += 1;
        assert!(!target.same_route(&current));
        current = target.clone();
        current.monitor_path.push_str("#REUSED");
        assert!(!target.same_route(&current));
    }
}
