use std::{mem::size_of, ptr::null_mut};
use windows_sys::Win32::{Devices::Display::*, Foundation::ERROR_INSUFFICIENT_BUFFER};

// DWM expresses desktop white in thousandths of the 80-nit scRGB reference.
// Look up the target belonging to this DXGI source, including after a topology change.
pub fn white_scale(name: &[u16; 32]) -> Option<f32> {
    for _ in 0..3 {
        let (mut paths, mut modes) = (0, 0);
        if unsafe { GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut paths, &mut modes) }
            != 0
        {
            return None;
        }
        let mut path_info = vec![DISPLAYCONFIG_PATH_INFO::default(); paths as usize];
        let mut mode_info = vec![DISPLAYCONFIG_MODE_INFO::default(); modes as usize];
        match unsafe {
            QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut paths,
                path_info.as_mut_ptr(),
                &mut modes,
                mode_info.as_mut_ptr(),
                null_mut(),
            )
        } {
            ERROR_INSUFFICIENT_BUFFER => continue,
            0 => {}
            _ => return None,
        }
        let as_name = |buf: &[u16]| {
            String::from_utf16_lossy(&buf[..buf.iter().position(|&c| c == 0).unwrap_or(buf.len())])
        };
        let wanted = as_name(name);
        for path in &path_info[..paths as usize] {
            let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
            source.header = DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                size: size_of_val(&source) as u32,
                adapterId: path.sourceInfo.adapterId,
                id: path.sourceInfo.id,
            };
            if unsafe { DisplayConfigGetDeviceInfo(&mut source.header) } != 0
                || !as_name(&source.viewGdiDeviceName).eq_ignore_ascii_case(&wanted)
            {
                continue;
            }
            let mut white = DISPLAYCONFIG_SDR_WHITE_LEVEL {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
                    size: size_of::<DISPLAYCONFIG_SDR_WHITE_LEVEL>() as u32,
                    adapterId: path.targetInfo.adapterId,
                    id: path.targetInfo.id,
                },
                SDRWhiteLevel: 0,
            };
            if unsafe { DisplayConfigGetDeviceInfo(&mut white.header) } == 0
                && white.SDRWhiteLevel != 0
            {
                return Some(1000.0 / white.SDRWhiteLevel as f32);
            }
        }
        break;
    }
    None
}
