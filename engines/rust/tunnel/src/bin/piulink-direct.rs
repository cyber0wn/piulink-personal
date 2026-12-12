use piulink_tunnel::{
    updates, Config, InputConfig, Role, Stats, TunnelSession, DESKTOP_FILE_RECEIVE_PORT,
};
use serde::Serialize;
use std::{
    env,
    io::{self, Read, Write},
    process,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::Duration,
};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Event<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    peer: Option<&'a str>,
    #[serde(skip_serializing_if = "is_zero")]
    file_transfer_port: u16,
    #[serde(skip_serializing_if = "is_false")]
    reverse_file_transfer: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    stats: Option<Stats>,
}

fn is_zero(v: &u16) -> bool {
    *v == 0
}

fn is_false(v: &bool) -> bool {
    !*v
}

fn write_event(ev: &Event<'_>) {
    if let Ok(mut payload) = serde_json::to_vec(ev) {
        payload.push(b'\n');
        let _ = io::stdout().write_all(&payload);
        let _ = io::stdout().flush();
    }
}

fn failure_reason(msg: &str) -> &'static str {
    let lower = msg.to_ascii_lowercase();
    if lower.contains("timed out") || lower.contains("timeout") || lower.contains("deadline") {
        "timeout"
    } else if lower.contains("ice checks failed")
        || lower.contains("no direct udp candidates")
        || lower.contains("cancelled")
    {
        "unreachable"
    } else {
        "unknown"
    }
}

fn main() {
    if let Err(err) = run() {
        write_event(&Event {
            kind: "error",
            reason: Some(failure_reason(&err)),
            message: Some(&err),
            peer: None,
            file_transfer_port: 0,
            reverse_file_transfer: false,
            stats: None,
        });
        process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().collect();
    if args.get(1).map(String::as_str) == Some("update") {
        let sub = &args[2..];
        match sub.first().map(String::as_str) {
            Some("check") if sub.len() == 3 => {
                let res = updates::check(&sub[1], &sub[2])?;
                let mut out = serde_json::to_vec(&res).map_err(|e| e.to_string())?;
                out.push(b'\n');
                io::stdout().write_all(&out).map_err(|e| e.to_string())?;
                return Ok(());
            }
            Some("prepare") if sub.len() == 5 => {
                let res = updates::prepare(&sub[1], &sub[2], &sub[3], &sub[4])?;
                let mut out = serde_json::to_vec(&res).map_err(|e| e.to_string())?;
                out.push(b'\n');
                io::stdout().write_all(&out).map_err(|e| e.to_string())?;
                return Ok(());
            }
            Some("prepare-confirmed") if sub.len() == 7 => {
                let res = updates::prepare_confirmed(
                    &sub[1], &sub[2], &sub[3], &sub[4], &sub[5], &sub[6],
                )?;
                let mut out = serde_json::to_vec(&res).map_err(|e| e.to_string())?;
                out.push(b'\n');
                io::stdout().write_all(&out).map_err(|e| e.to_string())?;
                return Ok(());
            }
            _ => {
                return Err(
                    "usage: update check CHANNEL INSTALLED | update prepare CHANNEL INSTALLED CACHE BASE | update prepare-confirmed CHANNEL INSTALLED CACHE BASE VERSION SHA256".into(),
                );
            }
        }
    }

    let mut raw_cfg = Vec::new();
    let mut stdin = io::stdin();
    // Read JSON config object from stdin; keep stdin open afterward so parent closing stdin cancels session.
    // InputConfig ends at matching outer brace or EOF up to 64 KiB.
    read_one_json_object(&mut stdin, 64 << 10, &mut raw_cfg)
        .map_err(|e| format!("read tunnel configuration from stdin: {e}"))?;
    let input: InputConfig = serde_json::from_slice(&raw_cfg)
        .map_err(|e| format!("read tunnel configuration from stdin: {e}"))?;

    let desktop_files = args.len() == 2 && args[1] == "--windows-file-transfer";
    if desktop_files && input.role != Role::Source {
        return Err("Windows file transfer mode requires the source role".into());
    }
    let receiver_port = if desktop_files {
        DESKTOP_FILE_RECEIVE_PORT
    } else {
        0
    };
    let mut cfg = Config::from_input(input, desktop_files, receiver_port);
    if desktop_files {
        cfg.reverse_file_transfer = true;
    }

    let cancelled = Arc::new(AtomicBool::new(false));
    let stdin_cancelled = cancelled.clone();
    thread::spawn(move || {
        let mut sink = [0u8; 512];
        while matches!(io::stdin().read(&mut sink), Ok(n) if n > 0) {}
        stdin_cancelled.store(true, Ordering::Release);
    });

    let session = match TunnelSession::start(cfg, Some(&cancelled)) {
        Ok(s) => Arc::new(s),
        Err(_) if cancelled.load(Ordering::Acquire) => return Ok(()),
        Err(e) => return Err(e),
    };

    write_event(&Event {
        kind: "ready",
        reason: None,
        message: None,
        peer: Some(session.peer_address()),
        file_transfer_port: session.file_transfer_local_port(),
        reverse_file_transfer: session.supports_reverse_file_transfer(),
        stats: None,
    });

    let ctrlc_session = session.clone();
    let ctrlc_flag = cancelled.clone();
    thread::spawn(move || {
        if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .build()
        {
            let _ = rt.block_on(tokio::signal::ctrl_c());
            ctrlc_flag.store(true, Ordering::Release);
            ctrlc_session.stop();
        }
    });

    let mut elapsed_ms = 0u64;
    while session.alive() {
        if cancelled.load(Ordering::Acquire) {
            session.stop();
            return Ok(());
        }
        thread::sleep(Duration::from_millis(200));
        elapsed_ms += 200;
        if elapsed_ms >= 10_000 {
            elapsed_ms = 0;
            write_event(&Event {
                kind: "stats",
                reason: None,
                message: None,
                peer: None,
                file_transfer_port: 0,
                reverse_file_transfer: false,
                stats: Some(session.stats()),
            });
        }
    }

    if cancelled.load(Ordering::Acquire) {
        Ok(())
    } else {
        session.wait()
    }
}

fn read_one_json_object<R: Read>(reader: &mut R, limit: usize, out: &mut Vec<u8>) -> io::Result<()> {
    let mut depth = 0usize;
    let mut started = false;
    let mut in_string = false;
    let mut escaped = false;
    let mut byte = [0u8; 1];

    while out.len() < limit {
        match reader.read(&mut byte)? {
            0 => break,
            _ => {
                let b = byte[0];
                if !started && b.is_ascii_whitespace() {
                    continue;
                }
                out.push(b);
                if in_string {
                    if escaped {
                        escaped = false;
                    } else if b == b'\\' {
                        escaped = true;
                    } else if b == b'"' {
                        in_string = false;
                    }
                } else {
                    match b {
                        b'"' => in_string = true,
                        b'{' => {
                            started = true;
                            depth += 1;
                        }
                        b'}' if started => {
                            depth -= 1;
                            if depth == 0 {
                                return Ok(());
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    if started && depth == 0 {
        Ok(())
    } else if out.len() >= limit {
        Err(io::Error::new(io::ErrorKind::InvalidData, "JSON input exceeds limit"))
    } else {
        Err(io::Error::new(io::ErrorKind::UnexpectedEof, "incomplete JSON input"))
    }
}
