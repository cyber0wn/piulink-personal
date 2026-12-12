#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
mod chrome;
#[cfg(windows)]
mod compact;
#[cfg(windows)]
mod frame_pacing;
#[cfg(windows)]
mod hid_pads;
#[cfg(windows)]
mod ipc;
#[cfg(windows)]
mod loading;
#[cfg(windows)]
mod mappings;
#[cfg(windows)]
mod mouse;
#[cfg(windows)]
mod pads;
#[cfg(windows)]
mod performance;
#[cfg(windows)]
mod stats_hud;
#[cfg(windows)]
#[path = "../../portable/client_stream_bar.rs"]
mod stream_bar;
#[cfg(windows)]
mod system_keys;
#[cfg(windows)]
mod virtual_pad;
#[cfg(windows)]
mod window;
#[cfg(windows)]
#[path = "../../portable/windows_bridge_policy.rs"]
mod windows_bridge_policy;

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    if std::env::args_os()
        .nth(1)
        .is_some_and(|flag| flag == "--piulink-key-mappings")
    {
        return match mappings::edit() {
            Ok(()) => std::process::ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("PiuLink key mapping: {error}");
                std::process::ExitCode::FAILURE
            }
        };
    }
    match window::run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("PiuLink player: {error}");
            if window::retryable(error.kind()) {
                std::process::ExitCode::from(10)
            } else {
                std::process::ExitCode::FAILURE
            }
        }
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("PiuLink Windows Player requires Windows.");
}
