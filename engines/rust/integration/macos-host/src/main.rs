//! Compatibility entry point for the macOS Host runtime.
#[cfg(target_os = "macos")]
fn main() -> std::process::ExitCode {
    match piulink_macos_capture::run_host() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Error: {error:#}");
            piulink_macos_capture::host_exit_status(&error).into()
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("PiuLinkHost requires macOS.");
    std::process::exit(1);
}
