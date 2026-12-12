use crate::listener::HostAddress;
use std::{
    collections::HashMap,
    io::{self, ErrorKind},
    net::{SocketAddr, UdpSocket},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TryRecvError},
        Arc, Mutex, Weak,
    },
    thread::{self, JoinHandle},
    time::Duration,
};

type Cookie = [u8; 16];
type Routes = Mutex<HashMap<Cookie, Route>>;
type Ports = Mutex<HashMap<SocketAddr, Weak<Channel>>>;

/// One receiver per concrete local address and fixed media port. The local
/// address preserves the interface selected by the paired TCP connection.
#[derive(Default)]
pub(crate) struct MediaUdp(Arc<Ports>);

struct Route {
    client: HostAddress,
    destination: Option<SocketAddr>,
    notify: SyncSender<SocketAddr>,
}

fn modern_cookie(packet: &[u8]) -> Option<Cookie> {
    if packet.len() < 20 {
        return None;
    }
    packet[..16].try_into().ok()
}

impl Route {
    fn receive(&mut self, from: SocketAddr) {
        if HostAddress::from(from) != self.client
            || self
                .destination
                .is_some_and(|destination| destination != from)
        {
            return;
        }
        self.destination = Some(from);
        // Repeated pings from the pinned endpoint are interchangeable. A
        // delayed consumer needs only one notification waiting for it.
        let _ = self.notify.try_send(from);
    }
}

struct Channel {
    socket: Arc<UdpSocket>,
    routes: Arc<Routes>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Channel {
    fn bind(address: SocketAddr, nonblocking: bool) -> io::Result<Self> {
        let socket = Arc::new(UdpSocket::bind(address)?);
        socket.set_nonblocking(nonblocking)?;
        if !nonblocking {
            socket.set_read_timeout(Some(Duration::from_millis(50)))?;
        }
        let routes: Arc<Routes> = Arc::default();
        let stop = Arc::new(AtomicBool::new(false));
        let worker = {
            let socket = socket.clone();
            let routes = routes.clone();
            let stop = stop.clone();
            thread::Builder::new()
                .name("piulink-media-udp".into())
                .spawn(move || {
                    let mut packet = [0u8; 2048];
                    while !stop.load(Ordering::Acquire) {
                        match socket.recv_from(&mut packet) {
                            Ok((length, from)) => {
                                if let Some(cookie) = modern_cookie(&packet[..length]) {
                                    if let Some(route) = routes.lock().unwrap().get_mut(&cookie) {
                                        route.receive(from);
                                    }
                                }
                            }
                            Err(error) if nonblocking && error.kind() == ErrorKind::WouldBlock => {
                                thread::sleep(Duration::from_millis(2));
                            }
                            Err(error)
                                if matches!(
                                    error.kind(),
                                    ErrorKind::TimedOut
                                        | ErrorKind::WouldBlock
                                        | ErrorKind::Interrupted
                                        | ErrorKind::ConnectionReset
                                        | ErrorKind::ConnectionRefused
                                ) || error.raw_os_error() == Some(10040) =>
                            {
                                ()
                            }
                            Err(error) => {
                                eprintln!("Media UDP receive failed: {error}");
                                break;
                            }
                        }
                    }
                    let mut routes = routes.lock().unwrap();
                    stop.store(true, Ordering::Release);
                    routes.clear();
                })?
        };
        Ok(Self {
            socket,
            routes,
            stop,
            worker: Some(worker),
        })
    }
}

impl Drop for Channel {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl MediaUdp {
    pub(crate) fn subscribe(
        &self,
        address: SocketAddr,
        client: HostAddress,
        cookie: Cookie,
        nonblocking: bool,
    ) -> io::Result<Endpoint> {
        let mut ports = self.0.lock().unwrap();
        let channel = match ports.get(&address).and_then(Weak::upgrade) {
            Some(channel) => channel,
            None => Arc::new(Channel::bind(address, nonblocking)?),
        };
        let address = channel.socket.local_addr()?;
        let (notify, receive) = mpsc::sync_channel(1);
        {
            let mut routes = channel.routes.lock().unwrap();
            if channel.stop.load(Ordering::Acquire) {
                return Err(io::Error::new(
                    ErrorKind::BrokenPipe,
                    "media UDP receiver stopped",
                ));
            }
            if routes.contains_key(&cookie) {
                return Err(io::Error::new(
                    ErrorKind::AlreadyExists,
                    "media ping cookie already registered",
                ));
            }
            routes.insert(
                cookie,
                Route {
                    client,
                    destination: None,
                    notify,
                },
            );
        }
        ports.insert(address, Arc::downgrade(&channel));
        Ok(Endpoint {
            channel: Some(channel),
            ports: self.0.clone(),
            address,
            cookie,
            receive,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ping(socket: &UdpSocket, destination: SocketAddr, cookie: Cookie, length: usize) {
        let mut packet = [0; 24];
        packet[..16].copy_from_slice(&cookie);
        socket.send_to(&packet[..length], destination).unwrap();
    }

    #[test]
    fn two_clients_on_one_source_port_keep_independent_destinations() {
        for (host, nonblocking) in [("127.0.0.1", true), ("::1", false)] {
            let host: HostAddress = host.parse().unwrap();
            let bind = host.with_port(0);
            let network = MediaUdp::default();
            let first = network
                .subscribe(bind, host, *b"first-session-01", nonblocking)
                .unwrap();
            let fixed = first.socket().local_addr().unwrap();
            let second = network
                .subscribe(fixed, host, *b"second-session02", nonblocking)
                .unwrap();
            assert!(std::ptr::eq(first.socket(), second.socket()));
            assert!(network
                .subscribe(fixed, host, first.cookie, nonblocking)
                .is_err());

            let a = UdpSocket::bind(bind).unwrap();
            let b = UdpSocket::bind(bind).unwrap();
            let wait = Duration::from_secs(2);
            ping(&b, fixed, second.cookie, 24);
            ping(&a, fixed, first.cookie, 20);
            assert_eq!(first.wait(wait).unwrap(), Some(a.local_addr().unwrap()));
            assert_eq!(second.wait(wait).unwrap(), Some(b.local_addr().unwrap()));

            ping(&b, fixed, first.cookie, 20);
            ping(&b, fixed, second.cookie, 20);
            assert_eq!(second.wait(wait).unwrap(), Some(b.local_addr().unwrap()));
            assert_eq!(first.poll().unwrap(), None);
            let retired = first.cookie;
            drop(first);

            ping(&a, fixed, retired, 20);
            ping(&b, fixed, second.cookie, 20);
            assert_eq!(second.wait(wait).unwrap(), Some(b.local_addr().unwrap()));
            b.set_read_timeout(Some(wait)).unwrap();
            second
                .socket()
                .send_to(b"reply", b.local_addr().unwrap())
                .unwrap();
            let mut reply = [0; 5];
            assert_eq!(b.recv_from(&mut reply).unwrap(), (5, fixed));
            assert_eq!(&reply, b"reply");
            drop(second);
            let _fresh = network
                .subscribe(fixed, host, retired, nonblocking)
                .unwrap();
        }
    }

    #[test]
    fn rejects_foreign_sources_short_packets_and_unknown_tokens() {
        let network = MediaUdp::default();
        let host: HostAddress = "127.0.0.1".parse().unwrap();
        let client = UdpSocket::bind(host.with_port(0)).unwrap();
        let selected = network
            .subscribe(host.with_port(0), host, [1; 16], true)
            .unwrap();
        let fixed = selected.socket().local_addr().unwrap();
        let foreign = network
            .subscribe(fixed, "127.0.0.2".parse().unwrap(), [2; 16], true)
            .unwrap();
        client.send_to(b"PING", fixed).unwrap();
        ping(&client, fixed, [3; 16], 20);
        ping(&client, fixed, selected.cookie, 19);
        ping(&client, fixed, foreign.cookie, 20);
        assert_eq!(selected.wait(Duration::from_millis(75)).unwrap(), None);
        assert_eq!(foreign.poll().unwrap(), None);
        ping(&client, fixed, selected.cookie, 20);
        assert_eq!(
            selected.wait(Duration::from_secs(2)).unwrap(),
            Some(client.local_addr().unwrap())
        );
    }
}

pub(crate) struct Endpoint {
    channel: Option<Arc<Channel>>,
    ports: Arc<Ports>,
    address: SocketAddr,
    cookie: Cookie,
    receive: Receiver<SocketAddr>,
}

impl Endpoint {
    pub(crate) fn socket(&self) -> &UdpSocket {
        &self.channel.as_ref().unwrap().socket
    }

    pub(crate) fn poll(&self) -> io::Result<Option<SocketAddr>> {
        match self.receive.try_recv() {
            Ok(address) => Ok(Some(address)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err(ErrorKind::BrokenPipe.into()),
        }
    }

    pub(crate) fn wait(&self, timeout: Duration) -> io::Result<Option<SocketAddr>> {
        match self.receive.recv_timeout(timeout) {
            Ok(address) => Ok(Some(address)),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => Err(ErrorKind::BrokenPipe.into()),
        }
    }
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        let mut ports = self.ports.lock().unwrap();
        if let Some(channel) = self.channel.take() {
            channel.routes.lock().unwrap().remove(&self.cookie);
            if Arc::strong_count(&channel) == 1 {
                ports.remove(&self.address);
            }
            // Close the last receiver before another launch can bind the port.
            drop(channel);
        }
    }
}
