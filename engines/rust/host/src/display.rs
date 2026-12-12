use serde_json::{json, Value};
use sha1::{Digest, Sha1};
use std::{
    mem::size_of,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Devices::DeviceAndDriverInstallation::{CM_Get_Device_IDW, CM_Locate_DevNodeW},
    Graphics::Gdi::{
        EnumDisplayDevicesW, EnumDisplaySettingsW, DEVMODEW, DISPLAY_DEVICEW,
        DISPLAY_DEVICE_ACTIVE, DISPLAY_DEVICE_PRIMARY_DEVICE, ENUM_CURRENT_SETTINGS,
    },
    System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_BINARY},
};

#[path = "display_mode_lease.rs"]
mod mode_lease;
#[path = "display_ccd.rs"]
mod ccd;
pub(crate) use ccd::safe_owned_monitor_detach;
#[path = "display_inventory.rs"]
mod inventory;
pub(crate) use inventory::management_displays;
#[path = "display_path_selection.rs"]
mod path_selection;
#[path = "display_topology_paths.rs"]
mod topology_paths;
pub(crate) use topology_paths::encoder_probing_allowed;
#[path = "display_topology_snapshot.rs"]
mod topology_snapshot;
#[path = "display_topology_lease.rs"]
mod topology_lease;
pub(crate) use topology_lease::TopologyLease;
pub(crate) use ccd::validate_current_database;
#[path = "display_hdr_windows.rs"]
pub(crate) mod hdr_windows;
#[path = "display_hdr_lease.rs"]
mod hdr_lease;
pub(crate) use hdr_lease::HdrLease;
pub use mode_lease::ModeLease;
pub(crate) use mode_lease::ModeRetry;

pub fn shortcut_output(index: usize) -> anyhow::Result<String> {
    use anyhow::Context;
    let displays = active_displays();
    let eligible: Vec<_> = crate::capture_topology::enumerate()?
        .iter()
        .filter_map(|output| {
            let name = text(&output.desc.DeviceName);
            displays.iter().find_map(|display| {
                display["display_name"].as_str()
                    .filter(|device| device.eq_ignore_ascii_case(&name))?;
                display["device_id"].as_str()
            })
        })
        .collect();
    eligible.get(index).or_else(|| eligible.last()).map(|id| (*id).to_owned())
        .context("no active output eligible for the display shortcut")
}
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}
fn text(buf: &[u16]) -> String {
    crate::capture_topology::utf16_text(buf)
}

fn instance_and_edid(path: &str) -> Option<(String, Vec<u8>)> {
    let (instance, _) = path.strip_prefix(r"\\?\")?.rsplit_once("#{")?;
    let id = wide(&instance.replace('#', r"\"));
    let mut dev = 0;
    let mut canonical = [0u16; 256];
    if unsafe { CM_Locate_DevNodeW(&mut dev, id.as_ptr(), 0) } != 0
        || unsafe { CM_Get_Device_IDW(dev, canonical.as_mut_ptr(), canonical.len() as u32, 0) } != 0
    {
        return None;
    }
    let name = text(&canonical);
    let subkey = wide(&format!(
        r"SYSTEM\CurrentControlSet\Enum\{name}\Device Parameters"
    ));
    let mut bytes = vec![0u8; 32768];
    let mut len = bytes.len() as u32;
    if unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            subkey.as_ptr(),
            wide("EDID").as_ptr(),
            RRF_RT_REG_BINARY,
            null_mut(),
            bytes.as_mut_ptr().cast(),
            &mut len,
        )
    } != 0
        || len == 0
    {
        return None;
    }
    bytes.truncate(len as usize);
    Some((name, bytes))
}

fn display_id(path: &str, metadata: Option<&(String, Vec<u8>)>) -> String {
    // Preserve saved display selections using the original UUIDv5 identity.
    let mut name = Vec::new();
    if let Some((instance, edid)) = metadata {
        let mut separators = instance.match_indices('&').map(|(i, _)| i);
        if let (Some(second), Some(third)) = (separators.nth(1), separators.next()) {
            name.extend_from_slice(edid);
            for ch in instance[..second]
                .encode_utf16()
                .chain(instance[third..].encode_utf16())
                // The existing SetupAPI identity includes the UTF-16 terminator.
                .chain(Some(0))
            {
                name.extend_from_slice(&ch.to_le_bytes());
            }
        }
    }
    if name.is_empty() {
        for ch in path.encode_utf16() {
            name.extend_from_slice(&ch.to_le_bytes());
        }
    }
    let mut hash = Sha1::new();
    hash.update([0u8; 16]);
    hash.update(name);
    let mut bytes: [u8; 16] = hash.finalize()[..16].try_into().unwrap();
    bytes[6] = (bytes[6] & 0x0f) | 0x50;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    uuid::Uuid::from_bytes(bytes).braced().to_string()
}

fn device(parent: *const u16, index: u32, flags: u32) -> Option<DISPLAY_DEVICEW> {
    let mut info = DISPLAY_DEVICEW {
        cb: size_of::<DISPLAY_DEVICEW>() as u32,
        ..Default::default()
    };
    (unsafe { EnumDisplayDevicesW(parent, index, &mut info, flags) } != 0).then_some(info)
}

// EnumDisplaySettingsW always reports physical pixels, including for a
// DPI-unaware service worker. DXGI DesktopCoordinates can be virtualized.
pub fn current_mode(name: &[u16; 32]) -> Option<DEVMODEW> {
    let mut mode = DEVMODEW {
        dmSize: size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    (unsafe { EnumDisplaySettingsW(name.as_ptr(), ENUM_CURRENT_SETTINGS, &mut mode) } != 0)
        .then_some(mode)
}

pub fn active_displays() -> Vec<Value> {
    let mut result = Vec::new();
    for adapter in (0..).map_while(|i| device(null(), i, 0)) {
        if adapter.StateFlags & DISPLAY_DEVICE_ACTIVE == 0 {
            continue;
        }
        let Some(mode) = current_mode(&adapter.DeviceName) else {
            continue;
        };
        let origin = unsafe { mode.Anonymous1.Anonymous2.dmPosition };
        for monitor in (0..).map_while(|i| device(adapter.DeviceName.as_ptr(), i, 1)) {
            if monitor.StateFlags & DISPLAY_DEVICE_ACTIVE == 0 {
                continue;
            }
            let path = text(&monitor.DeviceID);
            if path.is_empty() {
                continue;
            }
            let data = instance_and_edid(&path);
            let friendly = data
                .as_ref()
                .and_then(|(_, edid)| edid.get(54..126))
                .and_then(|d| d.chunks_exact(18).find(|b| b[..5] == [0, 0, 0, 0xfc, 0]))
                .map(|d| {
                    String::from_utf8_lossy(&d[5..])
                        .trim_matches(|c: char| c.is_whitespace() || c == '\0')
                        .to_string()
                })
                .unwrap_or_else(|| text(&monitor.DeviceString));
            result.push(json!({"device_id":display_id(&path,data.as_ref()),"display_name":text(&adapter.DeviceName),
                "friendly_name":friendly,"info":{"primary":adapter.StateFlags & DISPLAY_DEVICE_PRIMARY_DEVICE!=0,
                "resolution":{"width":mode.dmPelsWidth,"height":mode.dmPelsHeight},
                "refresh_rate":{"value":{"numerator":mode.dmDisplayFrequency,"denominator":1}},
                "origin_point":{"x":origin.x,"y":origin.y}}}));
        }
    }
    result
}

pub fn configured_output(name: &str) -> Option<String> {
    let id = uuid::Uuid::parse_str(name).ok();
    active_displays().iter().find_map(|display| {
        let device_id = display["device_id"].as_str()?;
        let matches = if let Some(id) = id {
            uuid::Uuid::parse_str(device_id).ok() == Some(id)
        } else {
            display["display_name"].as_str()?.eq_ignore_ascii_case(name)
        };
        matches.then(|| device_id.to_owned())
    })
}

pub(crate) fn hdr_targets(output_id: Option<&str>) -> anyhow::Result<Vec<hdr_windows::ActiveTarget>> {
    use anyhow::{ensure, Context};

    if let Some(id) = output_id {
        let wanted = uuid::Uuid::parse_str(id)?;
        let source = display_name(id)?.context("the configured HDR display is not active")?;
        let mut targets = hdr_windows::active_targets(&source)?;
        targets.retain(|target| {
            let path = &target.monitor_path;
            let identity = display_id(path, instance_and_edid(path).as_ref());
            uuid::Uuid::parse_str(&identity).ok() == Some(wanted)
        });
        ensure!(targets.len() == 1, "the configured HDR display is not unique");
        return Ok(targets);
    }

    let mut primary = (0..).map_while(|index| device(null(), index, 0)).filter(|adapter| {
        let flags = DISPLAY_DEVICE_ACTIVE | DISPLAY_DEVICE_PRIMARY_DEVICE;
        adapter.StateFlags & flags == flags
    });
    let source = primary.next().context("the primary HDR display is not active")?;
    ensure!(primary.next().is_none(), "the primary HDR source is not unique");
    hdr_windows::active_targets(&text(&source.DeviceName))
}

pub fn output_index(id: &str) -> anyhow::Result<u32> {
    use anyhow::Context;
    capture_target(Some(id), None)?
        .map(|(index, _)| index)
        .context("selected display is not available for capture")
}

fn display_name(id: &str) -> anyhow::Result<Option<String>> {
    let wanted = uuid::Uuid::parse_str(id)?;
    let mut names = active_displays().into_iter()
        .filter(|d| {
            d["device_id"]
                .as_str()
                .and_then(|s| uuid::Uuid::parse_str(s).ok())
                == Some(wanted)
        })
        .filter_map(|d| d["display_name"].as_str().map(str::to_owned));
    let name = names.next();
    anyhow::ensure!(names.next().is_none(), "display identity is ambiguous");
    Ok(name)
}

pub(crate) fn unique_id_for_name(name: &str) -> Option<String> {
    let mut ids = active_displays().into_iter()
        .filter(|display| {
            display["display_name"]
                .as_str()
                .is_some_and(|candidate| candidate.eq_ignore_ascii_case(name))
        })
        .filter_map(|display| display["device_id"].as_str().map(str::to_owned));
    let id = ids.next();
    ids.next().is_none().then_some(id).flatten()
}

pub(crate) fn capture_target(
    output_id: Option<&str>,
    adapter_name: Option<&str>,
) -> anyhow::Result<Option<(u32, crate::capture_topology::CaptureOutput)>> {
    let selected = select_stable_output(output_id, display_name, |name| {
        Ok(crate::capture_topology::enumerate()?.into_iter().enumerate().find_map(
            |(index, output)| {
                crate::capture_topology::matches(
                    &output.adapter_name,
                    &text(&output.desc.DeviceName),
                    adapter_name,
                    name,
                )
                .then_some((index as u32, output))
            },
        ))
    })?;
    if let (Some((_, output)), Some(_)) = (&selected, output_id) {
        crate::capture_topology::ensure_current(&output.factory)?;
    }
    Ok(selected)
}

// GDI names can be reassigned between inventory and DXGI enumeration. Refresh both
// views once and return no match if the requested monitor still cannot be confirmed.
fn select_stable_output<T>(
    id: Option<&str>,
    mut resolve: impl FnMut(&str) -> anyhow::Result<Option<String>>,
    mut select: impl FnMut(Option<&str>) -> anyhow::Result<Option<T>>,
) -> anyhow::Result<Option<T>> {
    let Some(id) = id else { return select(None) };
    let mut name = resolve(id)?;
    for _ in 0..2 {
        let Some(expected) = name.as_deref() else { break };
        let selected = select(Some(expected))?;
        let observed = resolve(id)?;
        if observed.as_deref().is_some_and(|s| s.eq_ignore_ascii_case(expected)) {
            return Ok(selected);
        }
        name = observed;
    }
    Ok(None)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explicit_selection_tracks_the_same_monitor_across_gdi_reassignment() {
        let select = |names: &[Option<&str>]| {
            let mut names = names.iter();
            select_stable_output(Some("requested"), |_| Ok(names.next().unwrap().map(str::to_owned)),
                |name| Ok(name.map(str::to_owned))).unwrap()
        };
        assert_eq!(select(&[Some("A"), Some("B"), Some("b")]).as_deref(), Some("B"));
        assert_eq!(select(&[Some("A"), None]), None);
        assert_eq!(select(&[Some("A"), Some("B"), Some("C")]), None);
    }

    #[test]
    #[ignore = "reads active Windows display and DXGI topology"]
    fn stable_monitor_id_resolves_to_the_same_active_output() {
        let inventory = active_displays();
        assert!(!inventory.is_empty());
        for display in inventory {
            let id = display["device_id"].as_str().unwrap();
            let (index, selected) = capture_target(Some(id), None).unwrap().unwrap();
            let reopened = crate::capture_topology::open_checked(index, selected.desc.Monitor.0 as usize).unwrap();
            assert!(display["display_name"].as_str().unwrap()
                .eq_ignore_ascii_case(&text(&reopened.desc.DeviceName)));
        }
    }

    #[test]
    fn display_uuid_preserves_existing_saved_monitor_id() {
        let monitor = (r"DISPLAY\QA0001\5&111&0&UID7".into(), (0..128).collect());
        assert_eq!(
            display_id("", Some(&monitor)),
            "{432e2277-2aae-58bc-8b2a-b12aa31946f1}"
        );
    }
}
