use super::*;
use std::{cell::RefCell, io::ErrorKind};

struct Hook {
    encode: Encode,
    destroy: Destroy,
    fail_at: usize,
    tiny: bool,
    calls: usize,
    destroyed: usize,
    status: i32,
}

thread_local! { static HOOK: RefCell<Option<Hook>> = const { RefCell::new(None) }; }

unsafe extern "C" fn encode(
    state: *mut c_void,
    pcm: *const f32,
    frames: i32,
    out: *mut u8,
    cap: i32,
) -> i32 {
    HOOK.with_borrow_mut(|hook| {
        let h = hook.as_mut().unwrap();
        h.calls += 1;
        let fault = h.calls == h.fail_at;
        // Keep the pointers valid. The real library decides the status code.
        let frames = if fault && !h.tiny { frames - 1 } else { frames };
        let cap = if fault && h.tiny { 1 } else { cap };
        let result = (h.encode)(state, pcm, frames, out, cap);
        if result < 0 {
            h.status = result;
        }
        result
    })
}

unsafe extern "C" fn destroy(state: *mut c_void) {
    HOOK.with_borrow_mut(|hook| {
        let h = hook.as_mut().unwrap();
        h.destroyed += 1;
        (h.destroy)(state)
    })
}

#[test]
#[ignore = "requires the packaged Windows opus.dll"]
fn real_opus_failure_stops_audio_worker() {
    let case = std::env::var("PIULINK_OPUS_REPLAY_CASE").unwrap_or_else(|_| "6,5,5,small".into());
    let fields: Vec<_> = case.split(',').collect();
    let channels: u8 = fields[0].parse().unwrap();
    let ms: u32 = fields[1].parse().unwrap();
    let fail_at: usize = fields[2].parse().unwrap();
    let tiny = fields[3] == "small";
    let receiver = UdpSocket::bind("127.0.0.1:0").unwrap();
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let destination = receiver.local_addr().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let sender_stop = stop.clone();
    let (done, result) = std::sync::mpsc::channel();
    let handle = thread::spawn(move || {
        let (layout, bitrate) = AudioLayout::standard(channels, false).unwrap();
        let mut opus = unsafe { Opus::open(bitrate, layout, ms) }?;
        HOOK.with_borrow_mut(|hook| {
            *hook = Some(Hook {
                encode: opus.encode,
                destroy: opus.destroy,
                fail_at,
                tiny,
                calls: 0,
                destroyed: 0,
                status: 0,
            })
        });
        opus.encode = encode;
        opus.destroy = destroy;
        let mut frames = 0;
        let sent = send_frames(
            &socket,
            destination,
            &[8u8; 16],
            11,
            ms,
            &opus,
            &sender_stop,
            |_| {
                frames += 1;
                if frames == 8 {
                    sender_stop.store(true, Ordering::Release);
                }
                true
            },
        );
        drop(opus);
        let counts = HOOK.with_borrow_mut(|hook| {
            let h = hook.take().unwrap();
            (h.calls, h.destroyed, h.status)
        });
        done.send(counts).unwrap();
        sent
    });
    let mut worker = Worker {
        stop,
        handle: Some(handle),
    };
    let (calls, destroyed, status) = result.recv_timeout(Duration::from_secs(5)).unwrap();
    let until = Instant::now() + Duration::from_secs(2);
    while !worker.handle.as_ref().unwrap().is_finished() {
        assert!(Instant::now() < until);
        thread::yield_now();
    }
    let exit = worker.check().unwrap_err().to_string();
    assert!(worker.check().is_ok(), "a worker can be joined only once");
    let wanted = if fail_at == 0 { 8 } else { fail_at - 1 };
    if fail_at == 0 {
        assert_eq!(exit, "audio worker ended");
        assert_eq!(status, 0);
    } else {
        let expected = if tiny {
            (-2, "buffer too small")
        } else {
            (-1, "invalid argument")
        };
        assert_eq!(status, expected.0);
        assert!(exit.contains(expected.1), "{exit}");
    }
    receiver.set_nonblocking(true).unwrap();
    let (mut data, mut parity) = (0usize, 0usize);
    let mut packet = [0u8; 2048];
    loop {
        match receiver.recv(&mut packet) {
            Ok(n) => match packet[1] {
                97 => {
                    assert!(n > 12 && (n - 12) % 16 == 0);
                    assert_eq!(u16::from_be_bytes([packet[2], packet[3]]) as usize, data);
                    data += 1;
                }
                127 => parity += 1,
                kind => panic!("unexpected RTP type {kind}"),
            },
            Err(e) if e.kind() == ErrorKind::WouldBlock => break,
            Err(e) => panic!("{e}"),
        }
    }
    assert_eq!(calls, if fail_at == 0 { 8 } else { fail_at });
    assert_eq!(destroyed, 1);
    assert_eq!(data, wanted);
    assert_eq!(parity, wanted / 4 * 2);
    println!(
        "OPUS_TRACE {calls} {data} {destroyed} {status} {}",
        u8::from(status < 0)
    );
}
