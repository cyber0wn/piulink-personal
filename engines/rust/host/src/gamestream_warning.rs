const DEFAULT_GAMESTREAM_PORT: u16 = 47989;

pub fn should_warn(port: u16, enabled: bool) -> bool {
    port == DEFAULT_GAMESTREAM_PORT && enabled
}

#[cfg(windows)]
pub fn warn_if_enabled_on_default_port(port: u16) {
    use std::ptr::null_mut;
    use windows_sys::Win32::{
        Foundation::ERROR_SUCCESS,
        System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD},
    };

    // Matches the pinned entry_handler.cpp registry query and leaves WOW64 view
    // selection at the process default, as the original does.
    let mut enabled = 0u32;
    let mut size = std::mem::size_of_val(&enabled) as u32;
    let result = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            windows_sys::w!("SOFTWARE\\NVIDIA Corporation\\NvStream"),
            windows_sys::w!("EnableStreaming"),
            RRF_RT_REG_DWORD,
            null_mut(),
            std::ptr::from_mut(&mut enabled).cast(),
            &mut size,
        )
    };
    if should_warn(port, result == ERROR_SUCCESS && enabled != 0) {
        eprintln!("GameStream is still enabled in GeForce Experience. This can conflict with the PiuLink Host.");
        eprintln!("Disable GameStream on the SHIELD tab in GeForce Experience or change the Host port setting.");
    }
}

#[cfg(not(windows))]
pub fn warn_if_enabled_on_default_port(_: u16) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warning_requires_default_port_and_enabled_registry_value() {
        for (port, enabled, expected) in [
            (47989, true, true),
            (47989, false, false),
            (48000, true, false),
            (48000, false, false),
        ] {
            assert_eq!(should_warn(port, enabled), expected);
        }
    }
}
