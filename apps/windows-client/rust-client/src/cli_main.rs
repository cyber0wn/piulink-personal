#[cfg(windows)]
fn main() -> std::process::ExitCode {
    piulink_windows_client::run_cli()
}

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
    eprintln!("PiuLink Windows Client requires Windows.");
    std::process::ExitCode::FAILURE
}
