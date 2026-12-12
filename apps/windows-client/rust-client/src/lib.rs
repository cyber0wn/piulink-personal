#![cfg(windows)]

mod auth_dialog;
mod cli;
mod clipboard;
mod commands;
mod devices;
mod invite;
mod matte_icons;
mod matte_theme;
mod matte_ui;
mod native_files;
mod native_session;
mod profile_settings;
mod settings;
pub mod ssh;
mod stream;
mod window;
mod window_style;

pub fn run_window() {
    if std::env::args_os().any(|arg| arg == "--classic-ui") {
        window::run();
    } else {
        matte_ui::run_matte_window();
    }
}

pub fn run_cli() -> std::process::ExitCode {
    cli::run()
}
