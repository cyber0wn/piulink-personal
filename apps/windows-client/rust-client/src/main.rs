#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
fn main() {
    piulink_windows_client::run_window();
}

#[cfg(not(windows))]
fn main() {
    eprintln!("PiuLink Windows Client requires Windows.");
}
