use crate::{
    audio_sender, media::encoder_path, media_crypto, recovery, stream_budget::AudioLayout,
};
use anyhow::{anyhow, bail, ensure, Context, Result};
use std::{
    ffi::{c_char, c_void, CStr},
    net::{SocketAddr, UdpSocket},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows::{
    core::{Owned, HSTRING, PCSTR},
    Win32::{
        Foundation::{HANDLE, HMODULE},
        System::{
            Com::*,
            LibraryLoader::*,
            Threading::{AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW},
        },
    },
};
use zeroize::Zeroizing;

pub struct Worker {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<Result<()>>>,
}

impl Worker {
    pub fn start(
        endpoint: crate::media_udp::Endpoint,
        key: &[u8; 16],
        key_id: u32,
        ms: u32,
        bitrate: i32,
        layout: AudioLayout,
        route: crate::audio_route::Route,
        qos: bool,
        deadline: crate::session_timeout::Deadline,
    ) -> Result<Self> {
        let secret = Zeroizing::new(*key);
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        let handle = thread::Builder::new()
            .name("piulink-audio".into())
            .spawn(move || {
                let addr = loop {
                    if worker_stop.load(Ordering::Acquire) {
                        return Ok(());
                    }
                    let Some(timeout) = endpoint_poll_timeout(deadline, Instant::now()) else {
                        bail!("audio endpoint timed out");
                    };
                    match endpoint.wait(timeout)? {
                        Some(addr) => {
                            ensure!(!deadline.expired(), "audio endpoint timed out");
                            break addr;
                        }
                        None => continue,
                    }
                };
                let socket = endpoint.socket();
                let _flow = crate::traffic_qos::Flow::enable(
                    socket, addr, crate::traffic_qos::Traffic::Audio, qos,
                );
                transmit(
                    socket,
                    addr,
                    &secret,
                    key_id,
                    ms,
                    bitrate,
                    layout,
                    route,
                    &worker_stop,
                )
            })?;
        Ok(Self {
            stop,
            handle: Some(handle),
        })
    }
    pub fn check(&mut self) -> Result<()> {
        if self.handle.as_ref().is_some_and(JoinHandle::is_finished) {
            self.handle
                .take()
                .unwrap()
                .join()
                .map_err(|_| anyhow!("audio worker panicked"))??;
            bail!("audio worker ended");
        }
        Ok(())
    }
}

fn endpoint_poll_timeout(
    deadline: crate::session_timeout::Deadline,
    now: Instant,
) -> Option<Duration> {
    let remaining = deadline
        .remaining_at(now)
        .min(Duration::from_millis(100));
    (!remaining.is_zero()).then_some(remaining)
}

pub(super) fn packet_duration_samples(ms: u32) -> Result<usize> {
    ensure!(matches!(ms, 5 | 10 | 20 | 40 | 60), "unsupported audio packet duration");
    Ok(ms as usize * 48)
}

struct AudioPacer {
    next: Instant,
    period: Duration,
}

impl AudioPacer {
    fn new(start: Instant, period: Duration) -> Self {
        Self { next: start, period }
    }

    fn delay(&self, now: Instant) -> Duration {
        self.next.saturating_duration_since(now)
    }

    fn wait_until_due(&self, stop: &AtomicBool) -> bool {
        while !stop.load(Ordering::Acquire) {
            let delay = self.delay(Instant::now());
            if delay.is_zero() {
                return true;
            }
            // Unparking cancels packet pacing without changing the normal deadline.
            thread::park_timeout(delay);
        }
        false
    }

    fn advance(&mut self, now: Instant) {
        let next = self.next + self.period;
        self.next = if next < now {
            now + self.period
        } else {
            next
        };
    }
}

#[cfg(test)]
mod timeout_tests {
    use super::*;

    #[test]
    fn accepts_opus_integer_frame_durations_and_rejects_unsupported_lengths() {
        for (ms, samples) in [(5, 240), (10, 480), (20, 960), (40, 1920), (60, 2880)] {
            assert_eq!(packet_duration_samples(ms).unwrap(), samples);
        }
        for ms in [0, 1, 2, 15, 30, 80] {
            assert!(packet_duration_samples(ms).is_err(), "unexpectedly accepted {ms} ms");
        }
    }

    #[test]
    fn audio_cookie_poll_never_exceeds_timeout_or_one_hundred_milliseconds() {
        let start = Instant::now();
        let short = crate::session_timeout::Deadline::at(start, Duration::from_millis(1));
        assert_eq!(
            endpoint_poll_timeout(short, start),
            Some(Duration::from_millis(1))
        );
        let long = crate::session_timeout::Deadline::at(start, Duration::from_secs(1));
        assert_eq!(
            endpoint_poll_timeout(long, start),
            Some(Duration::from_millis(100))
        );
        assert_eq!(endpoint_poll_timeout(short, start + Duration::from_millis(1)), None);
    }

    #[test]
    fn first_audio_capture_is_immediate_then_keeps_packet_pacing_without_catch_up() {
        let start = Instant::now();
        let period = Duration::from_millis(10);
        let mut pacer = AudioPacer::new(start, period);
        assert_eq!(pacer.delay(start), Duration::ZERO);
        pacer.advance(start);
        assert_eq!(pacer.delay(start), period);
        pacer.advance(start + Duration::from_millis(35));
        assert_eq!(pacer.delay(start + Duration::from_millis(35)), period);
    }

    #[test]
    fn stopping_worker_interrupts_a_pending_packet_deadline() {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let (enter, entered) = std::sync::mpsc::channel();
        let (complete, completed) = std::sync::mpsc::channel();
        let worker = thread::spawn(move || {
            let pacer = AudioPacer::new(
                Instant::now() + Duration::from_secs(5), Duration::from_millis(60),
            );
            enter.send(()).unwrap();
            complete.send(pacer.wait_until_due(&stopped)).unwrap();
        });
        entered.recv().unwrap();
        stop.store(true, Ordering::Release);
        worker.thread().unpark();
        let sent = completed.recv_timeout(Duration::from_secs(1)).unwrap();
        worker.join().unwrap();
        assert!(!sent);
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(h) = self.handle.take() {
            h.thread().unpark();
            let _ = h.join();
        }
    }
}

type Encode = unsafe extern "C" fn(*mut c_void, *const f32, i32, *mut u8, i32) -> i32;
#[cfg(test)]
#[path = "tests/surround_roundtrip.rs"]
mod roundtrip;
#[cfg(test)]
#[path = "tests/opus_worker.rs"]
mod encode_error;
type Destroy = unsafe extern "C" fn(*mut c_void);
// Moonlight reads a maximum of 1400 bytes per audio datagram. Allow for the
// longer repair header and the mandatory PKCS#7 padding on encrypted shards.
const MAX_OPUS_BYTES: usize = (1400 - 24) / 16 * 16 - 1;
struct Opus {
    bitrate: i32,
    channels: u8,
    state: *mut c_void,
    encode: Encode,
    describe: unsafe extern "C" fn(i32) -> *const c_char,
    destroy: Destroy,
    _library: Owned<HMODULE>,
}
impl Opus {
    unsafe fn open(bitrate: i32, layout: AudioLayout, ms: u32) -> Result<Self> {
        packet_duration_samples(ms)?;
        let bitrate = bitrate.min((MAX_OPUS_BYTES as u32 * 8000 / ms) as i32);
        let path = encoder_path()?.with_file_name("opus.dll");
        let library = Owned::new(
            LoadLibraryExW(
                &HSTRING::from(path.as_os_str()),
                None,
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
            .context("load opus.dll beside FFmpeg")?,
        );
        let symbol = |name: &'static [u8]| {
            GetProcAddress(*library, PCSTR::from_raw(name.as_ptr())).context("missing Opus export")
        };
        let create: unsafe extern "C" fn(
            i32,
            i32,
            i32,
            i32,
            *const u8,
            i32,
            *mut i32,
        ) -> *mut c_void = std::mem::transmute(symbol(b"opus_multistream_encoder_create\0")?);
        let ctl: unsafe extern "C" fn(*mut c_void, i32, ...) -> i32 =
            std::mem::transmute(symbol(b"opus_multistream_encoder_ctl\0")?);
        let encode: Encode = std::mem::transmute(symbol(b"opus_multistream_encode_float\0")?);
        let describe = std::mem::transmute(symbol(b"opus_strerror\0")?);
        let destroy: Destroy = std::mem::transmute(symbol(b"opus_multistream_encoder_destroy\0")?);
        let mut err = 0;
        let state = create(
            48000,
            layout.channels.into(),
            layout.streams.into(),
            layout.coupled.into(),
            layout.mapping.as_ptr(),
            2051,
            &mut err,
        );
        ensure!(!state.is_null(), "Opus encoder creation failed: {err}");
        let codec = Self {
            bitrate,
            channels: layout.channels,
            state,
            encode,
            describe,
            destroy,
            _library: library,
        };
        // Constant-size data packets allow the two FEC shards to repair ciphertext.
        ensure!(
            ctl(state, 4002, bitrate) == 0 && ctl(state, 4006, 0i32) == 0,
            "Opus CBR setup failed"
        );
        Ok(codec)
    }
}
impl Drop for Opus {
    fn drop(&mut self) {
        unsafe {
            (self.destroy)(self.state);
        }
    }
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}

struct ProAudio(HANDLE);
impl ProAudio {
    fn attach() -> Option<Self> {
        let mut index = 0;
        match unsafe { AvSetMmThreadCharacteristicsW(windows::core::w!("Pro Audio"), &mut index) } {
            Ok(handle) => Some(Self(handle)),
            Err(error) => {
                eprintln!("Audio: Pro Audio MMCSS unavailable: {error}");
                None
            }
        }
    }
}
impl Drop for ProAudio {
    fn drop(&mut self) {
        if let Err(error) = unsafe { AvRevertMmThreadCharacteristics(self.0) } {
            eprintln!("Audio: releasing Pro Audio MMCSS: {error}");
        }
    }
}

fn transmit(
    socket: &UdpSocket,
    addr: SocketAddr,
    key: &[u8; 16],
    key_id: u32,
    ms: u32,
    bitrate: i32,
    layout: AudioLayout,
    route: crate::audio_route::Route,
    stop: &AtomicBool,
) -> Result<()> {
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
    }
    let _com = Apartment;
    let channels = usize::from(layout.channels);
    let opus = unsafe { Opus::open(bitrate, layout, ms) }?;
    let samples = packet_duration_samples(ms)?;
    let continuous = route.continuous;
    let mut output = route.acquire(layout.channels)?;
    let _pro_audio = ProAudio::attach();
    let mut capture = crate::audio_capture::Loopback::new(layout.channels, samples, continuous);
    eprintln!("Audio: WASAPI rendering endpoint, 48 kHz {channels}-channel Opus at {} bps, {ms} ms, encrypted RTP (continuous={continuous})", opus.bitrate);
    send_frames(socket, addr, key, key_id, ms, &opus, stop, |pcm| {
        capture.read(pcm, || output.restore_stream_output())
    })
}

fn send_frames(
    socket: &UdpSocket,
    addr: SocketAddr,
    key: &[u8; 16],
    key_id: u32,
    ms: u32,
    opus: &Opus,
    stop: &AtomicBool,
    mut read: impl FnMut(&mut [f32]) -> bool,
) -> Result<()> {
    let samples = packet_duration_samples(ms)?;
    let mut pcm = vec![0f32; samples * usize::from(opus.channels)];
    let mut enc = [0u8; MAX_OPUS_BYTES];
    let mut rtp = [0; 12];
    let mut seq = 0u16;
    let mut pts = 0u32;
    let mut shards = [[0u8; 1440]; 6];
    let period = Duration::from_millis(ms.into());
    let mut pacer = AudioPacer::new(Instant::now(), period);

    while pacer.wait_until_due(stop) {
        pacer.advance(Instant::now());
        if !read(&mut pcm) {
            continue;
        }
        let n = unsafe {
            (opus.encode)(
                opus.state,
                pcm.as_ptr(),
                samples as i32,
                enc.as_mut_ptr(),
                enc.len() as i32,
            )
        };
        if n < 0 {
            let description = unsafe { CStr::from_ptr((opus.describe)(n)) }.to_string_lossy();
            bail!("Opus encode failed ({n}): {description}");
        }
        ensure!(n > 0, "Opus encoder returned an empty packet");
        let last = seq;
        let timestamp = pts;
        let index = (last % 4) as usize;
        let mut iv = [0; 16];
        audio_sender::pl_audio_iv(&mut iv, key_id, last);
        let data = &mut shards[index];
        let bytes = unsafe {
            media_crypto::pl_opus_crypt(
                key.as_ptr(),
                16,
                iv.as_ptr(),
                true,
                enc.as_ptr(),
                n as usize,
                data.as_mut_ptr(),
                data.len(),
            )
        };
        ensure!(bytes > 0, "audio encryption failed");
        let bytes = bytes as usize;
        let repair = audio_sender::pl_audio_data(&mut rtp, &mut seq, &mut pts, ms);
        let mut packet = [0; 1464];
        packet[..12].copy_from_slice(&rtp);
        packet[12..12 + bytes].copy_from_slice(&data[..bytes]);
        socket.send_to(&packet[..12 + bytes], addr)?;
        if repair {
            let ptrs = shards.each_mut().map(|s| s.as_mut_ptr());
            ensure!(
                unsafe { recovery::pl_audio_encode(ptrs.as_ptr(), bytes as u32) } == 0,
                "audio FEC failed"
            );
            for i in 0..2 {
                let mut header = [0; 24];
                audio_sender::pl_audio_parity(&mut header, last, timestamp, ms, i as u8);
                packet[..24].copy_from_slice(&header);
                packet[24..24 + bytes].copy_from_slice(&shards[4 + i][..bytes]);
                socket.send_to(&packet[..24 + bytes], addr)?;
            }
        }
    }

    Ok(())
}
