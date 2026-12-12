use super::ControlSocket;
use crate::{listener::HostAddress, teardown_watchdog::SessionStop};
use rusty_enet::{EventNoRef, Host, HostSettings, Packet, PeerID, PeerState};
use std::{
    collections::{hash_map::Entry, HashMap, HashSet},
    io::{self, ErrorKind},
    net::{SocketAddr, UdpSocket},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender, TryRecvError, TrySendError},
        Arc, Mutex, Weak,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

type Ports = Mutex<HashMap<SocketAddr, Weak<Port>>>;
type Reply = Sender<io::Result<()>>;
const MANAGE_INTERVAL: Duration = Duration::from_millis(100);

#[derive(Default)]
pub(crate) struct ControlHost(Arc<Ports>);

pub(crate) enum Incoming {
    Connected,
    Packet(Vec<u8>),
    Disconnected,
    Aborted,
}

struct IncomingQueue<T> {
    channel: T,
    aborted: Arc<AtomicBool>,
}

fn incoming_queue(
    capacity: usize,
) -> (
    IncomingQueue<SyncSender<Incoming>>,
    IncomingQueue<Receiver<Incoming>>,
) {
    let (sender, receiver) = mpsc::sync_channel(capacity);
    let aborted = Arc::new(AtomicBool::new(false));
    (
        IncomingQueue {
            channel: sender,
            aborted: aborted.clone(),
        },
        IncomingQueue {
            channel: receiver,
            aborted,
        },
    )
}

impl IncomingQueue<SyncSender<Incoming>> {
    fn try_send(&self, event: Incoming) -> bool {
        if self.aborted.load(Ordering::Acquire) {
            return false;
        }
        let sent = self.channel.try_send(event);
        if matches!(sent, Err(TrySendError::Full(_))) {
            self.aborted.store(true, Ordering::Release);
        }
        sent.is_ok()
    }

    fn abort(&self) {
        self.aborted.store(true, Ordering::Release);
    }
}

impl IncomingQueue<Receiver<Incoming>> {
    fn poll(&self) -> Option<Incoming> {
        if self.aborted.load(Ordering::Acquire) {
            return Some(Incoming::Aborted);
        }
        match self.channel.try_recv() {
            Ok(event) => {
                if self.aborted.load(Ordering::Acquire) {
                    Some(Incoming::Aborted)
                } else {
                    Some(event)
                }
            }
            Err(TryRecvError::Empty) => {
                if self.aborted.load(Ordering::Acquire) {
                    Some(Incoming::Aborted)
                } else {
                    None
                }
            }
            Err(TryRecvError::Disconnected) => Some(Incoming::Disconnected),
        }
    }

    fn is_aborted(&self) -> bool {
        self.aborted.load(Ordering::Acquire)
    }
}

enum Command {
    Register(u32, Route, Reply),
    Activate(u32, Reply),
    Send(u32, Vec<u8>, Reply),
    Flush(Reply),
    Release(u32, Reply),
    Stop,
}

struct Port {
    address: SocketAddr,
    commands: Sender<Command>,
    worker: Option<JoinHandle<()>>,
}

impl Port {
    fn bind(address: SocketAddr) -> io::Result<Self> {
        let socket = UdpSocket::bind(address)?;
        let address = socket.local_addr()?;
        let (commands, work) = mpsc::channel();
        let (started, ready) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("piulink-enet".into())
            .spawn(move || {
                let mut host = match Host::new(
                    ControlSocket::new(&socket),
                    HostSettings {
                        peer_limit: 128,
                        ..Default::default()
                    },
                ) {
                    Ok(host) => host,
                    Err(error) => {
                        let _ = started.send(Err(io::Error::other(format!(
                            "ENet initialization: {error:?}"
                        ))));
                        return;
                    }
                };
                if started.send(Ok(())).is_ok() {
                    dispatch(&mut host, work);
                }
            })?;
        ready.recv().map_err(|_| ErrorKind::BrokenPipe)??;
        Ok(Self {
            address,
            commands,
            worker: Some(worker),
        })
    }

    fn request(&self, send: impl FnOnce(Reply) -> Command) -> io::Result<()> {
        let (reply, result) = mpsc::channel();
        self.commands
            .send(send(reply))
            .map_err(|_| ErrorKind::BrokenPipe)?;
        result.recv().map_err(|_| ErrorKind::BrokenPipe)?
    }
}

impl Drop for Port {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Stop);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl ControlHost {
    pub(crate) fn register(
        &self,
        address: SocketAddr,
        client: HostAddress,
        token: u32,
        stop: Weak<SessionStop>,
    ) -> io::Result<Endpoint> {
        let mut ports = self.0.lock().unwrap();
        let port = match ports.get(&address).and_then(Weak::upgrade) {
            Some(port) => port,
            None => Arc::new(Port::bind(address)?),
        };
        let (notify, events) = incoming_queue(256);
        let route = Route {
            client,
            accepting: false,
            events: Some(notify),
            connection: None,
            stop,
        };
        port.request(|reply| Command::Register(token, route, reply))?;
        ports.insert(port.address, Arc::downgrade(&port));
        Ok(Endpoint {
            port: Some(port),
            ports: self.0.clone(),
            token,
            events,
        })
    }
}

pub(crate) struct Endpoint {
    port: Option<Arc<Port>>,
    ports: Arc<Ports>,
    token: u32,
    events: IncomingQueue<Receiver<Incoming>>,
}

impl Endpoint {
    pub(crate) fn local_addr(&self) -> SocketAddr {
        self.port.as_ref().unwrap().address
    }

    pub(crate) fn poll(&self) -> Option<Incoming> {
        self.events.poll()
    }

    pub(crate) fn is_aborted(&self) -> bool {
        self.events.is_aborted()
    }

    pub(crate) fn activate(&self) -> io::Result<()> {
        self.port
            .as_ref()
            .unwrap()
            .request(|reply| Command::Activate(self.token, reply))
    }

    pub(crate) fn send(&self, record: Vec<u8>) -> io::Result<()> {
        self.port
            .as_ref()
            .unwrap()
            .request(|reply| Command::Send(self.token, record, reply))
    }

    pub(crate) fn flush(&self) {
        let _ = self.port.as_ref().unwrap().request(Command::Flush);
    }
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        let mut ports = self.ports.lock().unwrap();
        if let Some(port) = self.port.take() {
            let _ = port.request(|reply| Command::Release(self.token, reply));
            if Arc::strong_count(&port) == 1 {
                ports.remove(&port.address);
            }
            drop(port);
        }
    }
}

struct Route {
    client: HostAddress,
    accepting: bool,
    events: Option<IncomingQueue<SyncSender<Incoming>>>,
    connection: Option<(PeerID, SocketAddr)>,
    stop: Weak<SessionStop>,
}

impl Route {
    fn begin_teardown(&self) {
        if let Some(stop) = self.stop.upgrade() {
            stop.begin_teardown();
        }
    }
}

impl Drop for Route {
    fn drop(&mut self) {
        if self.connection.is_some() {
            self.begin_teardown();
        }
    }
}

fn can_claim(client: HostAddress, address: SocketAddr, available: bool) -> bool {
    available && HostAddress::from(address) == client
}

#[derive(Default)]
struct Routes {
    by_token: HashMap<u32, Route>,
    by_peer: HashMap<PeerID, u32>,
}

impl Routes {
    fn detach(&mut self, host: &mut Host<ControlSocket<'_>>, peer: PeerID, terminate: bool) {
        if let Some(token) = self.by_peer.remove(&peer) {
            let route = self.by_token.get_mut(&token).unwrap();
            route.begin_teardown();
            if let Some(events) = route.events.take() {
                if terminate {
                    events.abort();
                }
            }
            if let Some((_, address)) = route.connection.take() {
                host.socket_mut().discard(address);
            }
            if terminate {
                host.peer_mut(peer).disconnect_now(0);
            }
        }
    }

    fn event(&mut self, host: &mut Host<ControlSocket<'_>>, event: EventNoRef) {
        match event {
            EventNoRef::Connect { peer, data } => {
                let address = host.peer_mut(peer).address();
                if let Some(address) = address {
                    let claimed = self.by_token.values().any(|route| {
                        route
                            .connection
                            .is_some_and(|(_, existing)| existing == address)
                    });
                    if !claimed {
                        let pending = self.by_token.get_mut(&data).filter(|route| {
                            can_claim(
                                route.client,
                                address,
                                route.accepting && route.connection.is_none(),
                            )
                        });
                        if let Some(route) = pending {
                            if route
                                .events
                                .as_ref()
                                .is_some_and(|events| events.try_send(Incoming::Connected))
                            {
                                route.connection = Some((peer, address));
                                self.by_peer.insert(peer, data);
                                host.peer_mut(peer).set_timeout(32, 15_000, 30_000);
                                host.socket_mut().accept(address);
                                return;
                            }
                        }
                        // A rejected connection never generates another event.
                        host.socket_mut().discard(address);
                    }
                }
                host.peer_mut(peer).disconnect_now(0);
            }
            EventNoRef::Disconnect { peer, .. } => self.detach(host, peer, false),
            EventNoRef::Receive { peer, packet, .. } => {
                if let Some(token) = self.by_peer.get(&peer) {
                    let route = self.by_token.get(token).unwrap();
                    if !route.events.as_ref().is_some_and(|events| {
                        events.try_send(Incoming::Packet(packet.data().to_vec()))
                    }) {
                        // A stalled session must not block other peers or lose
                        // reliable input records while reporting success.
                        self.detach(host, peer, true);
                    }
                }
            }
        }
    }

    fn command(&mut self, host: &mut Host<ControlSocket<'_>>, command: Command) -> bool {
        match command {
            Command::Register(token, route, reply) => {
                let result = match self.by_token.entry(token) {
                    Entry::Vacant(entry) => {
                        host.socket_mut().register_client(route.client);
                        entry.insert(route);
                        Ok(())
                    }
                    Entry::Occupied(_) => Err(io::Error::new(
                        ErrorKind::AlreadyExists,
                        "ENet connect data already registered",
                    )),
                };
                let _ = reply.send(result);
            }
            Command::Activate(token, reply) => {
                let result = self
                    .by_token
                    .get_mut(&token)
                    .ok_or_else(|| io::Error::from(ErrorKind::NotConnected))
                    .map(|route| {
                        if !route.accepting {
                            route.accepting = true;
                            host.socket_mut().allow(route.client);
                        }
                    });
                let _ = reply.send(result);
            }
            Command::Send(token, packet, reply) => {
                let result = self
                    .by_token
                    .get(&token)
                    .and_then(|route| route.connection)
                    .ok_or_else(|| io::Error::from(ErrorKind::NotConnected))
                    .and_then(|(peer, _)| {
                        host.peer_mut(peer)
                            .send(0, &Packet::reliable(packet))
                            .map_err(io::Error::other)
                    });
                let _ = reply.send(result);
            }
            Command::Flush(reply) => {
                host.flush();
                let _ = reply.send(Ok(()));
            }
            Command::Release(token, reply) => {
                if let Some(peer) = self
                    .by_token
                    .get(&token)
                    .and_then(|route| route.connection.map(|(peer, _)| peer))
                {
                    self.detach(host, peer, true);
                }
                if let Some(route) = self.by_token.remove(&token) {
                    if route.accepting {
                        host.socket_mut().remove_client(route.client);
                    }
                    host.socket_mut().unregister_client(route.client);
                }
                let _ = reply.send(Ok(()));
            }
            Command::Stop => return false,
        }
        true
    }
}

fn dispatch(host: &mut Host<ControlSocket<'_>>, work: Receiver<Command>) {
    let mut routes = Routes::default();
    let mut next_manage = Instant::now() + MANAGE_INTERVAL;
    let mut live_peers = HashSet::new();
    loop {
        for _ in 0..64 {
            let Ok(command) = work.try_recv() else { break };
            if !routes.command(host, command) {
                return;
            }
        }
        let mut busy = false;
        for _ in 0..128 {
            match host.service() {
                Ok(Some(event)) => {
                    let event = event.no_ref();
                    routes.event(host, event);
                    busy = true;
                }
                Ok(None) => break,
                Err(error) => {
                    drop(routes);
                    eprintln!("Shared ENet host failed: {error}");
                    return;
                }
            }
        }
        if Instant::now() >= next_manage {
            live_peers.clear();
            live_peers.extend(
                host.peers()
                    .filter(|peer| peer.state() != PeerState::Disconnected)
                    .filter_map(|peer| peer.address()),
            );
            host.socket_mut().retain_peers(&live_peers);
            next_manage = Instant::now() + MANAGE_INTERVAL;
        }
        if !busy {
            match work.recv_timeout(Duration::from_micros(250)) {
                Ok(command) => {
                    if !routes.command(host, command) {
                        return;
                    }
                }
                Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusty_enet::Event;

    #[test]
    fn control_queue_overflow_preempts_backlog_and_keeps_other_routes_running() {
        let (sender, receiver) = incoming_queue(1);
        let (other_sender, other_receiver) = incoming_queue(1);
        assert!(sender.try_send(Incoming::Packet(vec![1])));
        assert!(other_sender.try_send(Incoming::Packet(vec![2])));

        assert!(!sender.try_send(Incoming::Packet(vec![3])));
        assert!(receiver.is_aborted());
        assert!(matches!(receiver.poll(), Some(Incoming::Aborted)));
        drop(sender);
        assert!(matches!(receiver.poll(), Some(Incoming::Aborted)));

        assert!(!other_receiver.is_aborted());
        assert!(matches!(
            other_receiver.poll(), Some(Incoming::Packet(bytes)) if bytes == [2]
        ));
        assert!(other_receiver.poll().is_none());
    }

    #[test]
    fn control_queue_normal_eof_drains_in_order() {
        let (sender, receiver) = incoming_queue(2);
        assert!(sender.try_send(Incoming::Connected));
        assert!(sender.try_send(Incoming::Packet(vec![1])));
        drop(sender);

        assert!(matches!(receiver.poll(), Some(Incoming::Connected)));
        assert!(matches!(
            receiver.poll(), Some(Incoming::Packet(bytes)) if bytes == [1]
        ));
        assert!(!receiver.is_aborted());
        assert!(matches!(receiver.poll(), Some(Incoming::Disconnected)));
    }

    #[test]
    fn control_queue_forced_detach_bypasses_buffered_input() {
        let (sender, receiver) = incoming_queue(2);
        assert!(sender.try_send(Incoming::Connected));
        assert!(matches!(receiver.poll(), Some(Incoming::Connected)));
        assert!(sender.try_send(Incoming::Packet(vec![1])));
        sender.abort();
        drop(sender);
        assert!(matches!(receiver.poll(), Some(Incoming::Aborted)));
    }

    fn client(address: SocketAddr, token: u32) -> Host<UdpSocket> {
        let socket = UdpSocket::bind(HostAddress::from(address).with_port(0)).unwrap();
        let mut host = Host::new(
            socket,
            HostSettings {
                peer_limit: 1,
                ..Default::default()
            },
        )
        .unwrap();
        host.connect(address, 1, token).unwrap();
        host
    }

    fn pump(host: &mut Host<UdpSocket>, mut packet: impl FnMut(Packet)) -> bool {
        let mut ended = false;
        while let Some(event) = host.service().unwrap() {
            match event {
                Event::Receive {
                    packet: message, ..
                } => packet(message),
                Event::Disconnect { .. } => ended = true,
                _ => (),
            }
        }
        ended
    }

    fn until(mut condition: impl FnMut() -> bool) {
        let end = Instant::now() + Duration::from_secs(4);
        while !condition() {
            assert!(Instant::now() < end, "control event did not arrive");
            thread::sleep(Duration::from_millis(1));
        }
    }

    fn encrypted(key: &[u8; 16], from_host: bool, sequence: u32, payload: &[u8]) -> Vec<u8> {
        let mut wire = vec![0; 28 + payload.len()];
        wire[24..26].copy_from_slice(&0x55a1_u16.to_le_bytes());
        wire[26..28].copy_from_slice(&(payload.len() as u16).to_le_bytes());
        wire[28..].copy_from_slice(payload);
        assert!(crate::media_crypto::control(
            key, from_host, true, sequence, &mut wire
        ));
        wire
    }

    fn expect_packet(
        message: Option<Incoming>,
        key: &[u8; 16],
        other: &[u8; 16],
        payload: &[u8],
    ) -> bool {
        let Some(Incoming::Packet(mut wire)) = message else {
            return false;
        };
        assert!(!crate::media_crypto::control(
            other,
            false,
            false,
            0,
            &mut wire.clone()
        ));
        assert!(crate::media_crypto::control(
            key, false, false, 0, &mut wire
        ));
        assert_eq!(&wire[28..], payload);
        true
    }

    #[test]
    fn one_control_port_isolates_same_ip_clients_and_can_be_reused() {
        for (here, foreign) in [("127.0.0.1", "127.0.0.2"), ("::1", "::2")] {
            let here: HostAddress = here.parse().unwrap();
            let foreign: HostAddress = foreign.parse().unwrap();
            let hub = ControlHost::default();
            let (watchdog, armed) = crate::teardown_watchdog::Watchdog::record_arms();
            let first_stop = Arc::new(SessionStop::new(Some(&watchdog)));
            let second_stop = Arc::new(SessionStop::new(Some(&watchdog)));
            let a = hub.register(here.with_port(0), here, 111, Arc::downgrade(&first_stop)).unwrap();
            let address = a.local_addr();
            let b = hub.register(address, here, 222, Arc::downgrade(&second_stop)).unwrap();
            let deny = hub.register(address, foreign, 333, Weak::new()).unwrap();
            assert!(hub.register(address, here, 111, Weak::new()).is_err());
            assert_eq!(
                a.send(Vec::new()).unwrap_err().kind(),
                ErrorKind::NotConnected
            );

            let mut early = client(address, 111);
            until(|| pump(&mut early, |_| panic!("control before RTSP PLAY")));
            assert!(a.poll().is_none());
            first_stop.start_media();
            second_stop.start_media();
            a.activate().unwrap();
            b.activate().unwrap();
            deny.activate().unwrap();

            let mut wrong_source = client(address, 333);
            let mut wrong_token = client(address, 444);
            until(|| {
                pump(&mut wrong_source, |_| {
                    panic!("foreign address received control")
                })
            });
            until(|| {
                pump(&mut wrong_token, |_| {
                    panic!("unknown token received control")
                })
            });
            assert!(deny.poll().is_none());

            let mut second = client(address, 222);
            let mut first = client(address, 111);
            assert_ne!(
                first.socket().local_addr().unwrap(),
                second.socket().local_addr().unwrap()
            );
            let (mut ready_a, mut ready_b) = (false, false);
            until(|| {
                pump(&mut first, |_| ());
                pump(&mut second, |_| ());
                ready_a |= matches!(a.poll(), Some(Incoming::Connected));
                ready_b |= matches!(b.poll(), Some(Incoming::Connected));
                ready_a && ready_b
            });
            let key_a = [0x51; 16];
            let key_b = [0x23; 16];
            let from_a = b"input session one";
            let from_b = b"input session two";
            for (client, key, payload) in
                [(&mut first, &key_a, from_a), (&mut second, &key_b, from_b)]
            {
                let r = encrypted(key, false, 0, payload);
                client
                    .peer_mut(PeerID(0))
                    .send(0, &Packet::reliable(r))
                    .unwrap();
            }
            let (mut got_a, mut got_b) = (false, false);
            until(|| {
                pump(&mut first, |_| ());
                pump(&mut second, |_| ());
                got_a |= expect_packet(a.poll(), &key_a, &key_b, from_a);
                got_b |= expect_packet(b.poll(), &key_b, &key_a, from_b);
                got_a && got_b
            });

            first.peer_mut(PeerID(0)).disconnect(0);
            until(|| {
                pump(&mut first, |_| ());
                armed()
            });
            assert!(first_stop.armed());
            assert!(!second_stop.armed());
            until(|| {
                pump(&mut first, |_| ());
                matches!(a.poll(), Some(Incoming::Disconnected))
            });
            assert_eq!(
                a.send(Vec::new()).unwrap_err().kind(),
                ErrorKind::NotConnected
            );
            drop(a);
            first_stop.finish();
            b.send(encrypted(&key_b, true, 0, b"surviving peer"))
                .unwrap();
            b.flush();
            let mut seen = false;
            until(|| {
                assert!(!pump(&mut second, |packet| {
                    let mut wire = packet.data().to_vec();
                    assert!(!crate::media_crypto::control(
                        &key_a,
                        true,
                        false,
                        0,
                        &mut wire.clone()
                    ));
                    assert!(crate::media_crypto::control(
                        &key_b, true, false, 0, &mut wire
                    ));
                    assert_eq!(&wire[28..], b"surviving peer");
                    seen = true;
                }));
                seen
            });
            drop(b);
            drop(deny);
            let _fresh = hub.register(address, here, 111, Weak::new()).unwrap();
        }
    }
}
