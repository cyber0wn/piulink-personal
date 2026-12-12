use std::{
    env,
    io::{self, Write},
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = env::args().skip(1).collect();
    if args == ["--piulink-live-capture-fixture-id"] {
        println!("piulink-synthetic-nv12-v1");
        return Ok(());
    }
    let [index, width, height, rate, _, _, ..] = &args[..] else {
        return Err("Invalid synthetic output arguments".into());
    };
    let block =
        PathBuf::from(env::var_os("PIULINK_FIXTURE_BLOCK_FILE").ok_or("Missing block file")?);
    if std::fs::read_to_string(block).is_ok_and(|blocked| blocked == *index) {
        return Err("Synthetic output was deliberately disabled".into());
    }
    let markers = env::var("PIULINK_FIXTURE_MARKERS")?;
    let level = markers
        .split(',')
        .filter_map(|entry| entry.split_once(':'))
        .find(|(output, _)| *output == index)
        .and_then(|(_, level)| level.parse::<u8>().ok())
        .ok_or("Requested output has no synthetic marker")?;
    let width = width.parse::<usize>()?;
    let height = height.parse::<usize>()?;
    if (width, height) != (640, 360) {
        return Err("The fixture only generates 640x360 NV12".into());
    }
    let fps = match rate.split_once('/') {
        Some((n, d)) => n.parse::<f64>()? / d.parse::<f64>()?,
        None => rate.parse::<f64>()?,
    };
    if !(29.9..=30.1).contains(&fps) {
        return Err("The fixture only generates 30 FPS input".into());
    }
    let interval = Duration::from_secs_f64(1.0 / fps);
    let luma = width * height;
    let mut frame = vec![128; luma + luma / 2];
    frame[..luma].fill(level);
    let mut output = io::stdout().lock();
    let mut next = Instant::now();
    loop {
        match output.write_all(&frame).and_then(|()| output.flush()) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => return Ok(()),
            Err(error) => return Err(error.into()),
        }
        next += interval;
        thread::sleep(next.saturating_duration_since(Instant::now()));
    }
}
