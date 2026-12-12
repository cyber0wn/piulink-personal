#[cfg(target_os = "macos")]
use piulink_file_transfer::{pack_directory, validate_directory_name};
#[cfg(target_os = "macos")]
use std::{
    io,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

#[cfg(target_os = "macos")]
static STOPPED: AtomicBool = AtomicBool::new(false);

#[cfg(target_os = "macos")]
extern "C" fn on_stop(_: libc::c_int) {
    STOPPED.store(true, Ordering::Relaxed);
}

#[cfg(target_os = "macos")]
fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if matches!(args.as_slice(), [argument] if argument == "--help") {
        println!("Usage: PiuLinkDirectoryTransfer pack SOURCE OUTPUT");
        return;
    }
    let [command, source, output] = args.as_slice() else {
        eprintln!("Usage: PiuLinkDirectoryTransfer pack SOURCE OUTPUT");
        std::process::exit(2);
    };
    let (source, output) = (Path::new(source), Path::new(output));
    if command != "pack" || !source.is_absolute() || !output.is_absolute() {
        eprintln!("Directory transfer requires an absolute source and output path.");
        std::process::exit(2);
    }
    if let Err(error) = pack(source, output) {
        eprintln!("Cannot pack the directory: {error}");
        std::process::exit(1);
    }
}

#[cfg(target_os = "macos")]
fn pack(source: &Path, output: &Path) -> io::Result<()> {
    let name = source
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid folder name"))?;
    validate_directory_name(name)?;
    // The handler only changes a lock-free flag so the archiver can remove partial output.
    let handler = on_stop as *const () as libc::sighandler_t;
    if unsafe { libc::signal(libc::SIGTERM, handler) } == libc::SIG_ERR
        || unsafe { libc::signal(libc::SIGINT, handler) } == libc::SIG_ERR
    {
        return Err(io::Error::last_os_error());
    }
    pack_directory(source, output, || !STOPPED.load(Ordering::Relaxed))?;
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("PiuLinkDirectoryTransfer requires macOS.");
    std::process::exit(1);
}
