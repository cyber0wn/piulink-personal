use anyhow::{Context, Result};
use std::{io, mem::size_of, ptr::null_mut};
use windows_sys::Win32::{
    Devices::Display::*,
    Foundation::{ERROR_INSUFFICIENT_BUFFER, LUID},
};

pub(super) fn sdk(code: i32) -> Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code).into())
    }
}

pub(super) fn identity(adapter: LUID, id: u32) -> [u32; 3] {
    [adapter.LowPart, adapter.HighPart as u32, id]
}

pub(crate) fn validate_current_database() -> Result<()> {
    sdk(unsafe {
        SetDisplayConfig(
            0,
            null_mut(),
            0,
            null_mut(),
            SDC_VALIDATE | SDC_USE_DATABASE_CURRENT,
        )
    })
    .context("Windows display configuration is temporarily unavailable")
}

pub(super) fn query(
    flags: QUERY_DISPLAY_CONFIG_FLAGS,
) -> Result<(Vec<DISPLAYCONFIG_PATH_INFO>, Vec<DISPLAYCONFIG_MODE_INFO>)> {
    for _ in 0..5 {
        // Callers interpret the mode unions according to the query flags.
        let (mut paths, mut modes) = (0, 0);
        sdk(unsafe { GetDisplayConfigBufferSizes(flags, &mut paths, &mut modes) } as i32)?;
        let mut path_info = vec![DISPLAYCONFIG_PATH_INFO::default(); paths as usize];
        let mut mode_info = vec![DISPLAYCONFIG_MODE_INFO::default(); modes as usize];
        let mut stored_topology = 0;
        let topology = if flags & QDC_DATABASE_CURRENT != 0 {
            &mut stored_topology
        } else {
            null_mut()
        };
        let status = unsafe {
            QueryDisplayConfig(
                flags,
                &mut paths,
                path_info.as_mut_ptr(),
                &mut modes,
                mode_info.as_mut_ptr(),
                topology,
            )
        };
        if status == ERROR_INSUFFICIENT_BUFFER {
            continue;
        }
        sdk(status as i32)?;
        path_info.truncate(paths as usize);
        mode_info.truncate(modes as usize);
        return Ok((path_info, mode_info));
    }
    anyhow::bail!("Windows display layout is still changing")
}

pub(super) fn source_name(path: &DISPLAYCONFIG_PATH_INFO) -> Result<String> {
    let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
    source.header = DISPLAYCONFIG_DEVICE_INFO_HEADER {
        r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
        size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
        adapterId: path.sourceInfo.adapterId,
        id: path.sourceInfo.id,
    };
    sdk(unsafe { DisplayConfigGetDeviceInfo(&mut source.header) })?;
    Ok(text(&source.viewGdiDeviceName))
}

pub(super) fn target_name(path: &DISPLAYCONFIG_PATH_INFO) -> Result<DISPLAYCONFIG_TARGET_DEVICE_NAME> {
    let mut info = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
    info.header = DISPLAYCONFIG_DEVICE_INFO_HEADER {
        r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
        size: size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32,
        adapterId: path.targetInfo.adapterId,
        id: path.targetInfo.id,
    };
    sdk(unsafe { DisplayConfigGetDeviceInfo(&mut info.header) })
        .context("querying the Windows monitor interface")?;
    Ok(info)
}

pub(super) fn monitor_path(path: &DISPLAYCONFIG_PATH_INFO) -> Result<String> {
    Ok(text(&target_name(path)?.monitorDevicePath))
}

pub(super) fn text(value: &[u16]) -> String {
    let end = value
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(value.len());
    String::from_utf16_lossy(&value[..end])
}

fn is_owned_adapter_path(path: &str) -> bool {
    path.rsplit_once('#').is_some_and(|(instance, class)| {
        instance.eq_ignore_ascii_case(r"\\?\ROOT#DISPLAY#PIULINK")
            && class.starts_with('{') && class.ends_with('}')
            && uuid::Uuid::parse_str(&class[1..class.len() - 1]).is_ok()
    })
}

pub(crate) fn safe_owned_monitor_detach() -> Result<bool> {
    let (paths, _) = query(QDC_ONLY_ACTIVE_PATHS | QDC_VIRTUAL_MODE_AWARE)?;
    let mut physical = false;
    for path in paths {
        let mut name = DISPLAYCONFIG_ADAPTER_NAME::default();
        name.header = DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: DISPLAYCONFIG_DEVICE_INFO_GET_ADAPTER_NAME,
            size: size_of::<DISPLAYCONFIG_ADAPTER_NAME>() as u32,
            adapterId: path.targetInfo.adapterId,
            id: 0,
        };
        sdk(unsafe { DisplayConfigGetDeviceInfo(&mut name.header) })?;
        if is_owned_adapter_path(&text(&name.adapterDevicePath)) {
            return Ok(false); // The interactive topology recovery must detach it first.
        }
        physical |= matches!(
            path.targetInfo.outputTechnology,
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_HD15
            | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_SVIDEO
            | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_COMPOSITE_VIDEO
            | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_COMPONENT_VIDEO
            | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DVI
            | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_HDMI
            | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_LVDS
            | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_D_JPN
            | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_SDI
            | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EXTERNAL
            | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED
            | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EXTERNAL
            | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EMBEDDED
            | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_USB_TUNNEL
            | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL
        ) && !monitor_path(&path)?.trim().is_empty();
    }
    Ok(physical)
}

#[cfg(test)]
mod owned_adapter_tests {
    #[test]
    fn compares_the_complete_owned_identity() {
        let class = "{5b45201d-f2f2-4f3b-85bb-30ff1f953599}";
        for (instance, expected) in [("piulink", true), ("piulink2", false), ("0002", false)] {
            assert_eq!(super::is_owned_adapter_path(&format!(r"\\?\ROOT#DISPLAY#{instance}#{class}")), expected);
        }
        assert!(!super::is_owned_adapter_path(r"\\?\ROOT#DISPLAY#PIULINK#{}"));
    }
}
