use piulink_macos_capture::Capture;
use std::{
    env,
    io::{self, Write},
    path::Path,
};

fn main() -> io::Result<()> {
    let mut args = env::args().skip(1);
    let helper = args.next().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "usage: capture <helper> [capture options]",
        )
    })?;
    let options: Vec<String> = args.collect();
    let options: Vec<&str> = options.iter().map(String::as_str).collect();
    let mut capture = Capture::start(Path::new(&helper), &options)?;
    let mut output = io::stdout().lock();
    let mut count = 0;
    while let Some(frame) = capture.read_frame()? {
        output.write_all(&frame)?;
        count += 1;
    }
    eprintln!("Captured {count} H.264 access units");
    if count == 0 {
        return Err(io::Error::other("capture returned no frames"));
    }
    Ok(())
}
