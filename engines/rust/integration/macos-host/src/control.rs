//! Session-scoped GameStream control over ENet. Only authenticated records from
//! the RTSP peer may dispatch local input.
use crate::listener::HostAddress;
#[cfg(target_os = "macos")]
use crate::{gamepad_input::GamepadInput, gamepad_native::NativeGamepad, input::Input};
use rusty_enet::{
    EventNoRef, Host, HostSettings, Packet, PacketReceived, Socket, SocketOptions, MTU_MAX,
};
use std::{
    collections::BTreeSet,
    io::{self, ErrorKind},
    net::{SocketAddr, UdpSocket},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

pub(crate) use crate::media_crypto;
#[cfg(all(test, target_os = "macos"))]
#[path = "../../wire/pointer.rs"]
mod pointer;

const RECORD_HEADER: usize = 28;
const RECORD_MAX: usize = 65539;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const AUTH_TIMEOUT: Duration = Duration::from_secs(2);
const INPUT_PERMISSION_INTERVAL: Duration = Duration::from_millis(500);
const REPLAY_WINDOW: u32 = 1024;
const INPUT_DATA: u16 = 0x0206;
const REQUEST_IDR: u16 = 0x0302;
const HDR_MODE: u16 = 0x010e;
const PIULINK_EXT: u16 = 0x55a0;
const PIULINK_ACK: u16 = 0x55a1;

pub struct Control {
    address: SocketAddr,
    signals: Arc<Signals>,
    target: Arc<Mutex<InputTarget>>,
    worker: Option<JoinHandle<()>>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct InputTarget {
    display: Option<u32>,
    video: [u32; 2],
}

struct Signals {
    stopped: Arc<AtomicBool>,
    active: AtomicBool,
    hdr: AtomicBool,
    connected: AtomicBool,
    keyframe: AtomicBool,
    cursor_hidden: AtomicBool,
    cursor_dirty: AtomicBool,
}

impl Control {
    /// Starts a single control endpoint for an authenticated RTSP session. A
    /// connection requires the expected IP, SETUP connect data and a valid
    /// AES-GCM record with the stream key.
    #[allow(clippy::too_many_arguments)]
    #[cfg(target_os = "macos")]
    pub fn start(
        local: SocketAddr,
        allowed_remote: HostAddress,
        token: u32,
        key: [u8; 16],
        display: Option<u32>,
        video: [u32; 2],
        stopped: Arc<AtomicBool>,
    ) -> io::Result<Self> {
        let selected = Arc::new(Mutex::new(InputTarget { display, video }));
        let routing = selected.clone();
        Self::start_with_input(
            local,
            allowed_remote,
            token,
            key,
            stopped,
            selected,
            move || {
                let keyboard = input_on_target(routing, move |target| {
                    permission_gated_input(
                        Input::has_access,
                        move || {
                            let mut input = Input::new(target.display, target.video)?;
                            Ok(move |packet: &[u8]| input.handle_packet(packet))
                        },
                        Instant::now,
                    )
                });
                let gamepads = NativeGamepad::new().ok().map(GamepadInput::new);
                Ok(route_input(gamepads, keyboard, |error| {
                    eprintln!("Remote controller unavailable: {error}");
                }))
            },
        )
    }

    pub(crate) fn start_with_input<F, I>(
        local: SocketAddr,
        allowed_remote: HostAddress,
        token: u32,
        key: [u8; 16],
        stopped: Arc<AtomicBool>,
        target: Arc<Mutex<InputTarget>>,
        make_input: F,
    ) -> io::Result<Self>
    where
        F: FnOnce() -> io::Result<I> + Send + 'static,
        I: FnMut(u32, &[u8]) -> io::Result<bool>,
    {
        if stopped.load(Ordering::Acquire) {
            return Err(io::Error::new(
                ErrorKind::Interrupted,
                "session already stopped",
            ));
        }
        let socket = UdpSocket::bind(local)?;
        let address = socket.local_addr()?;
        let settings = HostSettings {
            peer_limit: 4,
            ..HostSettings::default()
        };
        let mut host = Host::new(PeerSocket(socket, allowed_remote), settings)
            .map_err(|error| io::Error::other(format!("ENet control initialization: {error}")))?;
        host.set_maximum_packet_size(RECORD_MAX)
            .map_err(io::Error::other)?;
        host.set_maximum_waiting_data(4 * RECORD_MAX)
            .map_err(io::Error::other)?;

        let signals = Arc::new(Signals {
            stopped,
            active: AtomicBool::new(false),
            hdr: AtomicBool::new(false),
            connected: AtomicBool::new(false),
            keyframe: AtomicBool::new(false),
            cursor_hidden: AtomicBool::new(false),
            cursor_dirty: AtomicBool::new(false),
        });
        let worker_signals = signals.clone();
        let key = Zeroizing::new(key);
        let worker = thread::Builder::new()
            .name("piulink-session-control".into())
            .spawn(move || {
                #[cfg(target_os = "macos")]
                crate::promote_realtime_thread();
                let signals = Finished(worker_signals);
                while !signals.0.active.load(Ordering::Acquire) {
                    if signals.0.stopped.load(Ordering::Acquire) {
                        return;
                    }
                    thread::park_timeout(Duration::from_millis(10));
                }
                if signals.0.stopped.load(Ordering::Acquire) {
                    return;
                }
                let input = match make_input() {
                    Ok(input) => Some(input),
                    Err(error) => {
                        eprintln!("Remote input unavailable: {error}");
                        None
                    }
                };
                if let Err(error) = serve(&mut host, token, &key, input, &signals.0) {
                    eprintln!("ENet control stopped: {error}");
                }
            })?;
        Ok(Self {
            address,
            signals,
            target,
            worker: Some(worker),
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.address
    }

    /// Accepts control connections after the authenticated RTSP PLAY.
    pub fn activate(&self, hdr: bool) {
        self.signals.hdr.store(hdr, Ordering::Relaxed);
        self.signals.active.store(true, Ordering::Release);
        if let Some(worker) = &self.worker {
            worker.thread().unpark();
        }
    }

    /// Becomes true on the first authenticated record and clears when the worker stops.
    pub fn connected(&self) -> bool {
        self.signals.connected.load(Ordering::Acquire)
    }

    /// Coalesces multiple encrypted keyframe requests between encoder ticks.
    pub fn take_keyframe_request(&self) -> bool {
        self.signals.keyframe.swap(false, Ordering::AcqRel)
    }

    pub fn cursor_hidden(&self) -> bool {
        self.signals.cursor_hidden.load(Ordering::Acquire)
    }

    pub fn take_cursor_change(&self) -> Option<bool> {
        self.signals
            .cursor_dirty
            .swap(false, Ordering::AcqRel)
            .then(|| self.signals.cursor_hidden.load(Ordering::Acquire))
    }

    /// Excludes input dispatch while the first replacement frame is sent.
    /// A failed frame publication leaves the previous input target in place.
    pub fn publish_capture<E>(
        &self,
        display: u32,
        video: [u32; 2],
        publish: impl FnOnce() -> Result<bool, E>,
    ) -> Result<bool, E> {
        publish_target(
            &self.target,
            InputTarget {
                display: Some(display),
                video,
            },
            publish,
        )
    }
}

#[cfg(target_os = "macos")]
fn route_input<S: crate::gamepad_input::GamepadSink>(
    mut gamepads: Option<GamepadInput<S>>,
    mut keyboard: impl FnMut(&[u8]) -> io::Result<bool>,
    mut report_error: impl FnMut(io::Error),
) -> impl FnMut(u32, &[u8]) -> io::Result<bool> {
    let mut reported_error = false;
    move |sequence, body| {
        if let Some(gamepads) = &mut gamepads {
            match gamepads.handle_packet(sequence, body) {
                Ok(true) => return Ok(true),
                Ok(false) => (),
                Err(error) => {
                    if !reported_error {
                        report_error(error);
                        reported_error = true;
                    }
                    return Ok(true);
                }
            }
        }
        keyboard(body)
    }
}

fn publish_target<E>(
    selected: &Mutex<InputTarget>,
    target: InputTarget,
    publish: impl FnOnce() -> Result<bool, E>,
) -> Result<bool, E> {
    let mut selected = selected.lock().unwrap();
    let published = publish()?;
    if published {
        *selected = target;
    }
    Ok(published)
}

fn input_on_target<I>(
    selected: Arc<Mutex<InputTarget>>,
    mut connect: impl FnMut(InputTarget) -> I,
) -> impl FnMut(&[u8]) -> io::Result<bool>
where
    I: FnMut(&[u8]) -> io::Result<bool>,
{
    let mut input: Option<(InputTarget, I)> = None;
    move |packet| {
        let target = selected.lock().unwrap();
        if input
            .as_ref()
            .is_none_or(|(current, _)| *current != *target)
        {
            // Drop the former sink first so it releases any held keys/buttons at
            // their original location before using the replacement coordinate map.
            drop(input.take());
            input = Some((*target, connect(*target)));
        }
        let (_, receiver) = input.as_mut().unwrap();
        receiver(packet)
    }
}

fn permission_gated_input<I>(
    mut allowed: impl FnMut() -> bool,
    mut connect: impl FnMut() -> io::Result<I>,
    mut now: impl FnMut() -> Instant,
) -> impl FnMut(&[u8]) -> io::Result<bool>
where
    I: FnMut(&[u8]) -> io::Result<bool>,
{
    let mut input: Option<I> = None;
    let mut next_check = None;
    let mut permitted = false;
    let mut logged_error = false;
    move |packet| {
        let instant = now();
        if next_check.is_none_or(|deadline| instant >= deadline) {
            next_check = Some(instant + INPUT_PERMISSION_INTERVAL);
            let currently_allowed = allowed();
            if currently_allowed && !permitted {
                // Release old held keys and buttons once macOS can accept those events again.
                input = None;
            }
            permitted = currently_allowed;
            if permitted && input.is_none() {
                match connect() {
                    Ok(receiver) => {
                        input = Some(receiver);
                        logged_error = false;
                    }
                    Err(error) if !logged_error => {
                        eprintln!("Remote input unavailable: {error}");
                        logged_error = true;
                    }
                    Err(_) => {}
                }
            }
        }
        if !permitted {
            return Ok(false);
        }
        match &mut input {
            Some(receiver) => match receiver(packet) {
                Err(error)
                    if matches!(
                        error.kind(),
                        ErrorKind::NotFound | ErrorKind::PermissionDenied
                    ) =>
                {
                    input = None;
                    Ok(false)
                }
                result => result,
            },
            None => Ok(false),
        }
    }
}

impl Drop for Control {
    fn drop(&mut self) {
        self.signals.stopped.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            let _ = worker.join();
        }
    }
}

struct Finished(Arc<Signals>);

impl Drop for Finished {
    fn drop(&mut self) {
        self.0.connected.store(false, Ordering::Release);
        self.0.stopped.store(true, Ordering::Release);
    }
}

struct PeerSocket(UdpSocket, HostAddress);

impl Socket for PeerSocket {
    type Address = SocketAddr;
    type Error = io::Error;

    fn init(&mut self, _: SocketOptions) -> io::Result<()> {
        self.0.set_nonblocking(true)
    }

    fn send(&mut self, peer: SocketAddr, packet: &[u8]) -> io::Result<usize> {
        Socket::send(&mut self.0, peer, packet)
    }

    fn receive(
        &mut self,
        buffer: &mut [u8; MTU_MAX],
    ) -> io::Result<Option<(SocketAddr, PacketReceived)>> {
        // Bound work before yielding to ENet and the session's stop flag even if
        // a sender continues writing datagrams from another address.
        let mut datagram = [0; MTU_MAX + 1];
        for _ in 0..32 {
            match self.0.recv_from(&mut datagram) {
                Ok((size, peer)) if size <= MTU_MAX && HostAddress::from(peer) == self.1 => {
                    buffer[..size].copy_from_slice(&datagram[..size]);
                    return Ok(Some((peer, PacketReceived::Complete(size))));
                }
                Ok(_) => {}
                Err(error) if error.kind() == ErrorKind::WouldBlock => return Ok(None),
                Err(error)
                    if matches!(
                        error.kind(),
                        ErrorKind::Interrupted
                            | ErrorKind::ConnectionReset
                            | ErrorKind::ConnectionRefused
                    ) =>
                {
                    return Ok(None)
                }
                Err(error) => return Err(error),
            }
        }
        Ok(None)
    }
}

#[derive(Default)]
struct Sequences {
    newest: u32,
    seen: BTreeSet<u32>,
}

impl Sequences {
    fn accept(&mut self, sequence: u32) -> bool {
        if self.newest.saturating_sub(sequence) >= REPLAY_WINDOW {
            return false;
        }
        if sequence > self.newest {
            self.newest = sequence;
            let first = sequence.saturating_sub(REPLAY_WINDOW - 1);
            while self.seen.first().is_some_and(|value| *value < first) {
                self.seen.pop_first();
            }
        }
        self.seen.insert(sequence)
    }
}

fn authenticate<'a>(
    key: &[u8; 16],
    record: &'a mut [u8],
    received: &mut Sequences,
) -> Option<(u32, u16, &'a [u8])> {
    if !(RECORD_HEADER..=RECORD_MAX).contains(&record.len())
        || !media_crypto::control(key, false, false, 0, record)
    {
        return None;
    }
    let sequence = u32::from_le_bytes(record[4..8].try_into().ok()?);
    if !received.accept(sequence) {
        return None;
    }
    let kind = u16::from_le_bytes(record[24..26].try_into().ok()?);
    Some((sequence, kind, &record[RECORD_HEADER..]))
}

fn hdr_record(key: &[u8; 16], sequence: u32) -> io::Result<[u8; RECORD_HEADER + 27]> {
    let mut record = [0; RECORD_HEADER + 27];
    record[24..26].copy_from_slice(&HDR_MODE.to_le_bytes());
    record[26..28].copy_from_slice(&27u16.to_le_bytes());
    record[28] = 1;
    // The HEVC stream supplies its colorimetry. The desktop capture does not
    // supply measured mastering luminance or content light levels.
    if !media_crypto::control(key, true, true, sequence, &mut record) {
        return Err(io::Error::other("HDR control encryption failed"));
    }
    Ok(record)
}

fn piulink_ack_record(
    key: &[u8; 16],
    sequence: u32,
    operation: u32,
    value: u32,
) -> io::Result<[u8; RECORD_HEADER + 8]> {
    let mut record = [0; RECORD_HEADER + 8];
    record[24..26].copy_from_slice(&PIULINK_ACK.to_le_bytes());
    record[26..28].copy_from_slice(&8u16.to_le_bytes());
    record[28..32].copy_from_slice(&operation.to_le_bytes());
    record[32..36].copy_from_slice(&value.to_le_bytes());
    if !media_crypto::control(key, true, true, sequence, &mut record) {
        return Err(io::Error::other("PiuLink control ack encryption failed"));
    }
    Ok(record)
}

#[cfg(unix)]
fn wait_socket_readable(socket: &UdpSocket, timeout_ms: i32) {
    use std::os::fd::AsRawFd;
    let mut pfd = libc::pollfd {
        fd: socket.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    let _ = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
}

#[cfg(not(unix))]
fn wait_socket_readable(_socket: &UdpSocket, timeout_ms: i32) {
    thread::sleep(Duration::from_millis(timeout_ms.max(0) as u64));
}

fn serve(
    host: &mut Host<PeerSocket>,
    token: u32,
    key: &[u8; 16],
    mut input: Option<impl FnMut(u32, &[u8]) -> io::Result<bool>>,
    signals: &Signals,
) -> io::Result<()> {
    let deadline = Instant::now() + CONNECT_TIMEOUT;
    let mut selected = None;
    let mut received = Sequences::default();
    let mut server_sequence = 0u32;
    while !signals.stopped.load(Ordering::Acquire) {
        let connected = signals.connected.load(Ordering::Acquire);
        if !connected {
            let now = Instant::now();
            if now >= deadline {
                return Err(io::Error::new(
                    ErrorKind::TimedOut,
                    "no authenticated control peer",
                ));
            }
            if let Some((peer, expires)) = selected {
                if now >= expires {
                    host.peer_mut(peer).disconnect_now(0);
                    selected = None;
                }
            }
        }
        match host.service()?.map(|event| event.no_ref()) {
            Some(EventNoRef::Connect { peer, data }) => {
                if selected.is_none() && data == token {
                    host.peer_mut(peer).set_timeout(8, 1500, 8000);
                    selected = Some((peer, Instant::now() + AUTH_TIMEOUT));
                } else {
                    host.peer_mut(peer).disconnect_now(0);
                }
            }
            Some(EventNoRef::Disconnect { peer, .. })
                if selected.is_some_and(|(selected, _)| selected == peer) =>
            {
                if connected {
                    return Ok(());
                }
                selected = None;
            }
            Some(EventNoRef::Receive { peer, packet, .. })
                if selected.is_some_and(|(selected, _)| selected == peer) =>
            {
                let mut record = packet.data().to_vec();
                if let Some((sequence, kind, body)) = authenticate(key, &mut record, &mut received)
                {
                    if !connected && signals.hdr.load(Ordering::Relaxed) {
                        let seq = server_sequence;
                        server_sequence = server_sequence.wrapping_add(1);
                        host.peer_mut(peer)
                            .send(
                                0,
                                &Packet::reliable(hdr_record(key, seq)?.as_slice()),
                            )
                            .map_err(io::Error::other)?;
                        host.flush();
                    }
                    match kind {
                        INPUT_DATA => {
                            if let Some(receiver) = &mut input {
                                if let Err(error) = receiver(sequence, body) {
                                    eprintln!("Remote input disabled for this session: {error}");
                                    input = None;
                                }
                            }
                        }
                        REQUEST_IDR => signals.keyframe.store(true, Ordering::Release),
                        PIULINK_EXT if body.len() == 8 => {
                            let op = u32::from_le_bytes(body[..4].try_into().unwrap());
                            let val = u32::from_le_bytes(body[4..8].try_into().unwrap());
                            eprintln!("PiuLink control ext: op={op} val={val}");
                            match (op, val) {
                                (0, _) => {
                                    let seq = server_sequence;
                                    server_sequence = server_sequence.wrapping_add(1);
                                    let ack = piulink_ack_record(key, seq, 0, 4)?;
                                    host.peer_mut(peer)
                                        .send(0, &Packet::reliable(ack.as_slice()))
                                        .map_err(io::Error::other)?;
                                    host.flush();
                                }
                                (2 | 4, 0 | 1) => {
                                    let hide = val == 1;
                                    signals.cursor_hidden.store(hide, Ordering::Release);
                                    signals.cursor_dirty.store(true, Ordering::Release);
                                    let seq = server_sequence;
                                    server_sequence = server_sequence.wrapping_add(1);
                                    let ack = piulink_ack_record(
                                        key,
                                        seq,
                                        op,
                                        if hide { 1 } else { 2 },
                                    )?;
                                    host.peer_mut(peer)
                                        .send(0, &Packet::reliable(ack.as_slice()))
                                        .map_err(io::Error::other)?;
                                    host.flush();
                                }
                                _ => {}
                            }
                        }
                        _ => {}
                    }
                    signals.connected.store(true, Ordering::Release);
                }
            }
            None => wait_socket_readable(&host.socket().0, 1),
            _ => {}
        }
    }
    if let Some((peer, _)) = selected {
        host.peer_mut(peer).disconnect_now(0);
    }
    Ok(())
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use crate::input::{decode_packet, InputReport};
    use rusty_enet::Event;
    use std::{
        cell::{Cell, RefCell},
        sync::mpsc,
    };

    #[test]
    fn hdr_control_is_host_authenticated_and_omits_unknown_metadata() {
        let key = [0x32; 16];
        let record = hdr_record(&key, 0).unwrap();
        let mut wrong_direction = record;
        assert!(!media_crypto::control(
            &key,
            false,
            false,
            0,
            &mut wrong_direction
        ));
        let mut unpacked = record;
        assert!(media_crypto::control(&key, true, false, 0, &mut unpacked));
        assert_eq!(&unpacked[24..29], &[0x0e, 0x01, 27, 0, 1]);
        assert_eq!(&unpacked[29..], &[0; 26]);
    }

    #[test]
    fn authenticated_controller_failure_leaves_keyboard_input_available() -> io::Result<()> {
        struct Unavailable;
        impl crate::gamepad_input::GamepadSink for Unavailable {
            fn attach(&mut self, _: usize) -> io::Result<()> {
                Err(ErrorKind::PermissionDenied.into())
            }
            fn report(
                &mut self,
                _: usize,
                _: &crate::gamepad_input::GamepadReport,
            ) -> io::Result<()> {
                unreachable!("an unattached controller cannot receive a report")
            }
            fn detach(&mut self, _: usize) {}
        }
        let errors = Cell::new(0);
        let key = [18; 16];
        let mut seen = Sequences::default();
        let mut input = route_input(
            Some(GamepadInput::new(Unavailable)),
            |report| {
                assert_eq!(report, b"keyboard");
                Ok(true)
            },
            |error| {
                assert_eq!(error.kind(), ErrorKind::PermissionDenied);
                errors.set(errors.get() + 1);
            },
        );
        let arrive = [0, 0, 0, 12, 4, 0, 0, 0x55, 0, 0, 0, 0, 0, 0, 0, 0];
        let mut wrong_key = record(&[0; 16], false, 1, INPUT_DATA, &arrive);
        assert!(authenticate(&key, &mut wrong_key, &mut seen).is_none());
        let mut handle = |sequence, body| {
            let mut encrypted = record(&key, false, sequence, INPUT_DATA, body);
            let (sequence, kind, body) = authenticate(&key, &mut encrypted, &mut seen).unwrap();
            assert_eq!(kind, INPUT_DATA);
            input(sequence, body)
        };
        assert!(handle(1, &arrive)?);
        let mut second = arrive;
        second[8] = 1;
        assert!(handle(2, &second)?);
        assert!(handle(3, b"keyboard")?);
        assert_eq!(errors.get(), 1);
        Ok(())
    }

    #[test]
    fn mapping_changes_only_when_the_replacement_frame_is_published() -> io::Result<()> {
        struct Receiver<'a>(InputTarget, &'a RefCell<Vec<(InputTarget, bool)>>);
        impl Receiver<'_> {
            fn record(&self) {
                self.1.borrow_mut().push((self.0, true));
            }
        }
        impl Drop for Receiver<'_> {
            fn drop(&mut self) {
                self.1.borrow_mut().push((self.0, false));
            }
        }
        let actions = RefCell::new(Vec::new());
        let original = InputTarget {
            display: Some(10),
            video: [1920, 1080],
        };
        // Geometry can change while the physical display remains the same.
        let resized = InputTarget {
            video: [1680, 1050],
            ..original
        };
        let selected = Arc::new(Mutex::new(original));
        let mut input = input_on_target(selected.clone(), |target| {
            let sink = Receiver(target, &actions);
            move |_: &[u8]| {
                sink.record();
                Ok(true)
            }
        });
        assert!(input(b"before")?);
        assert!(!publish_target(&selected, resized, || Ok::<_, io::Error>(
            false
        ))?);
        assert!(
            publish_target(&selected, resized, || Err::<bool, _>(io::Error::other(
                "encoder failed"
            )))
            .is_err()
        );
        assert!(input(b"after rollback")?);
        assert!(publish_target(&selected, resized, || {
            assert!(matches!(
                selected.try_lock(),
                Err(std::sync::TryLockError::WouldBlock)
            ));
            Ok::<_, io::Error>(true)
        })?);
        assert!(input(b"after commit")?);
        assert_eq!(
            *actions.borrow(),
            [
                (original, true),
                (original, true),
                (original, false),
                (resized, true)
            ]
        );
        Ok(())
    }

    #[test]
    fn missing_screen_does_not_permanently_disable_authenticated_input() -> io::Result<()> {
        let clock = Cell::new(Instant::now());
        let count = Cell::new(0);
        let mut receive = permission_gated_input(
            || true,
            || {
                count.set(count.get() + 1);
                let attempt = count.get();
                Ok(move |_: &[u8]| {
                    if attempt == 1 {
                        Err(ErrorKind::NotFound.into())
                    } else {
                        Ok(true)
                    }
                })
            },
            || clock.get(),
        );
        assert!(!receive(b"disconnected")?);
        assert!(!receive(b"before retry")?);
        clock.set(clock.get() + INPUT_PERMISSION_INTERVAL);
        assert!(receive(b"after retry")?);
        assert_eq!(count.get(), 2);
        Ok(())
    }

    #[test]
    fn session_input_acquires_releases_and_recovers_without_restarting() -> io::Result<()> {
        struct Sink<'a>(&'a Cell<usize>);
        impl Drop for Sink<'_> {
            fn drop(&mut self) {
                self.0.set(self.0.get() + 1);
            }
        }
        let permission = Cell::new(false);
        let clock = Cell::new(Instant::now());
        let acquisitions = Cell::new(0);
        let releases = Cell::new(0);
        let acquire = || {
            acquisitions.set(acquisitions.get() + 1);
            let sink = Sink(&releases);
            let acquisitions = &acquisitions;
            Ok(move |packet: &[u8]| {
                let _ = &sink;
                assert_eq!(sink.0.get() + 1, acquisitions.get());
                Ok(packet == b"input")
            })
        };
        let mut input = permission_gated_input(|| permission.get(), acquire, || clock.get());
        assert!(!input(b"input")?);
        permission.set(true);
        assert!(!input(b"input")?);
        assert_eq!(acquisitions.get(), 0);
        clock.set(clock.get() + INPUT_PERMISSION_INTERVAL);
        assert!(input(b"input")?);
        permission.set(false);
        clock.set(clock.get() + INPUT_PERMISSION_INTERVAL);
        assert!(!input(b"input")?);
        assert_eq!(releases.get(), 0);
        permission.set(true);
        clock.set(clock.get() + INPUT_PERMISSION_INTERVAL);
        assert!(input(b"input")?);
        assert_eq!(acquisitions.get(), 2);
        drop(input);
        assert_eq!(releases.get(), 2);
        Ok(())
    }

    fn record(key: &[u8; 16], host: bool, seq: u32, kind: u16, body: &[u8]) -> Vec<u8> {
        let mut wire = vec![0; 24];
        wire.extend_from_slice(&kind.to_le_bytes());
        wire.extend_from_slice(&(body.len() as u16).to_le_bytes());
        wire.extend_from_slice(body);
        assert!(media_crypto::control(key, host, true, seq, &mut wire));
        wire
    }

    #[test]
    fn authenticates_direction_and_key_and_allows_bounded_reordering() {
        let key = [3; 16];
        let mut received = Sequences::default();
        let mut wrong_direction = record(&key, true, 5000, INPUT_DATA, b"packet");
        let mut wrong_key = record(&[4; 16], false, 5000, INPUT_DATA, b"packet");
        assert_eq!(
            authenticate(&key, &mut wrong_direction, &mut received),
            None
        );
        assert_eq!(authenticate(&key, &mut wrong_key, &mut received), None);

        let wire = record(&key, false, 2048, INPUT_DATA, b"packet");
        assert_eq!(
            authenticate(&key, &mut wire.clone(), &mut received),
            Some((2048, INPUT_DATA, &b"packet"[..]))
        );
        assert_eq!(authenticate(&key, &mut wire.clone(), &mut received), None);

        let mut reordered = record(&key, false, 2047, REQUEST_IDR, b"");
        let mut stale = record(&key, false, 1024, REQUEST_IDR, b"");
        assert_eq!(
            authenticate(&key, &mut reordered, &mut received),
            Some((2047, REQUEST_IDR, &b""[..]))
        );
        assert_eq!(authenticate(&key, &mut stale, &mut received), None);
    }

    #[test]
    fn control_loop_rejects_wrong_connect_data_and_signals_a_real_enet_disconnect() {
        let localhost = "127.0.0.1:0".parse::<SocketAddr>().unwrap();
        let stopped = Arc::new(AtomicBool::new(false));
        let key = [12; 16];
        // Empty video geometry keeps this test entirely separate from CoreGraphics input.
        let control = Control::start(
            localhost,
            localhost.into(),
            17,
            key,
            None,
            [0, 0],
            stopped.clone(),
        )
        .unwrap();
        let mut client = Host::new(
            UdpSocket::bind(localhost).unwrap(),
            HostSettings {
                peer_limit: 1,
                ..HostSettings::default()
            },
        )
        .unwrap();
        let bad = client.connect(control.local_addr(), 1, 16).unwrap().id();
        let gate = Instant::now() + Duration::from_millis(30);
        while Instant::now() < gate {
            assert!(client.service().unwrap().is_none());
            thread::sleep(Duration::from_millis(1));
        }
        control.activate(false);
        let end = Instant::now() + Duration::from_secs(3);
        let mut rejected = false;
        while Instant::now() < end {
            if let Some(Event::Disconnect { peer, .. }) = client.service().unwrap() {
                assert_eq!(peer.id(), bad);
                rejected = true;
                break;
            }
            thread::sleep(Duration::from_millis(1));
        }
        assert!(rejected);
        assert!(!control.connected());
        assert!(!stopped.load(Ordering::Acquire));

        let good = client.connect(control.local_addr(), 1, 17).unwrap().id();
        let end = Instant::now() + Duration::from_secs(3);
        while Instant::now() < end && !control.connected() {
            if let Some(Event::Connect { peer, .. }) = client.service().unwrap() {
                assert_eq!(peer.id(), good);
                peer.send(
                    0,
                    &Packet::reliable(record(&key, false, 0, REQUEST_IDR, b"")),
                )
                .unwrap();
            }
            thread::sleep(Duration::from_millis(1));
        }
        assert!(control.connected());
        assert!(control.take_keyframe_request());
        assert!(!control.take_keyframe_request());

        client.peer_mut(good).disconnect_now(0);
        let end = Instant::now() + Duration::from_secs(3);
        while Instant::now() < end && !stopped.load(Ordering::Acquire) {
            thread::sleep(Duration::from_millis(1));
        }
        assert!(stopped.load(Ordering::Acquire));
        assert!(!control.connected());
    }

    #[test]
    fn encrypted_loopback_delivers_mapped_input_to_virtual_sink_without_replay() {
        let address = "127.0.0.1:0".parse::<SocketAddr>().unwrap();
        let key = [42; 16];
        let token = 38;
        let stopped = Arc::new(AtomicBool::new(false));
        let (send, events) = mpsc::channel();
        let control = Control::start_with_input(
            address,
            address.into(),
            token,
            key,
            stopped,
            Default::default(),
            || {
                Ok(move |_: u32, body: &[u8]| {
                    let Some(report) = decode_packet(body) else {
                        return Ok(false);
                    };
                    send.send(report).map_err(io::Error::other)?;
                    Ok(true)
                })
            },
        )
        .unwrap();
        control.activate(false);

        let mut client = Host::new(
            UdpSocket::bind(address).unwrap(),
            HostSettings {
                peer_limit: 1,
                ..HostSettings::default()
            },
        )
        .unwrap();
        client.connect(control.local_addr(), 1, token).unwrap();

        let key_down = [0, 0, 0, 10, 3, 0, 0, 0, 0, b'A', 0x80, 1, 0, 0];
        let mut key_up = key_down;
        key_up[4] = 4;
        let pointer = [0, 0, 0, 14, 5, 0, 0, 0, 0, 160, 0, 120, 0, 0, 1, 64, 0, 240];
        let relative = [0, 0, 0, 8, 7, 0, 0, 0, 0xff, 0xf6, 0, 40];
        let wheel = [0, 0, 0, 10, 10, 0, 0, 0, 0, 120, 0, 120, 0, 0];
        let horizontal_wheel = [0, 0, 0, 6, 1, 0, 0, 0x55, 0xff, 0x88];
        let mut button_down = [0; 9];
        let mut button_up = [0; 9];
        pointer::pl_pointer_button(&mut button_down, 7, 3, true);
        pointer::pl_pointer_button(&mut button_up, 8, 3, true);
        let text = "PiuLink 中文 👋";
        let mut text_packet = Vec::new();
        text_packet.extend_from_slice(&(4 + text.len() as u32).to_be_bytes());
        text_packet.extend_from_slice(&0x17u32.to_le_bytes());
        text_packet.extend_from_slice(text.as_bytes());
        let bad_text = [0, 0, 0, 6, 0x17, 0, 0, 0, 0xf0, 0x9f];
        let pressed = record(&key, false, 0, INPUT_DATA, &key_down);
        let moved = record(&key, false, 1, INPUT_DATA, &pointer);
        let mut tampered = moved.clone();
        tampered[8] ^= 1;
        let packets = [
            pressed.clone(),
            pressed, // Application-layer replay, with a different reliable ENet sequence.
            tampered,
            moved,
            record(&key, false, 2, INPUT_DATA, &button_down),
            record(&key, false, 3, INPUT_DATA, &relative),
            record(&key, false, 4, INPUT_DATA, &button_up),
            record(&key, false, 5, INPUT_DATA, &wheel),
            record(&key, false, 6, INPUT_DATA, &horizontal_wheel),
            record(&key, false, 7, INPUT_DATA, &key_up),
            record(&key, false, 8, INPUT_DATA, &text_packet),
            record(&key, false, 9, INPUT_DATA, &bad_text),
            record(&key, false, 10, INPUT_DATA, &pointer[..17]), // Invalid inner report.
            record(&key, false, 11, REQUEST_IDR, b""), // Reliable channel ordering marks the end.
        ];

        let deadline = Instant::now() + Duration::from_secs(3);
        let mut complete = false;
        while Instant::now() < deadline {
            if let Some(Event::Connect { peer, .. }) = client.service().unwrap() {
                for packet in &packets {
                    peer.send(0, &Packet::reliable(packet.as_slice())).unwrap();
                }
            }
            if control.take_keyframe_request() {
                complete = true;
                break;
            }
            thread::sleep(Duration::from_millis(1));
        }
        assert!(complete, "the encrypted loopback never completed");
        assert_eq!(
            events.try_iter().collect::<Vec<_>>(),
            [
                InputReport::Key {
                    code: 0,
                    modifiers: 1,
                    pressed: true
                },
                InputReport::Absolute {
                    position: [160, 120],
                    extent: [320, 240]
                },
                InputReport::Button {
                    index: 1,
                    pressed: true
                },
                InputReport::Relative { delta: [-10, 40] },
                InputReport::Button {
                    index: 1,
                    pressed: false
                },
                InputReport::Scroll {
                    distance: 120,
                    horizontal: false
                },
                InputReport::Scroll {
                    distance: -120,
                    horizontal: true
                },
                InputReport::Key {
                    code: 0,
                    modifiers: 1,
                    pressed: false
                },
                InputReport::Text {
                    text: text.to_owned()
                },
            ]
        );
    }
}
