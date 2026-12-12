use crate::{
    listener::HostAddress,
    traffic_qos::{Flow, Traffic},
};
use rusty_enet::{PacketReceived, Socket, SocketOptions, MTU_MAX};
use std::{
    collections::{HashMap, HashSet},
    io,
    net::{SocketAddr, UdpSocket},
};
mod qos;
mod shared;
use qos::{Decision, Handshake};
pub(crate) use shared::{ControlHost, Endpoint, Incoming};

struct ControlSocket<'a> {
    socket: &'a UdpSocket,
    registered: HashMap<SocketAddr, usize>,
    clients: HashMap<SocketAddr, usize>,
    tags: HashMap<SocketAddr, PeerQos<'a>>,
}

struct PeerQos<'a> {
    handshake: Handshake,
    flow: Option<Flow<'a>>,
}

impl<'a> ControlSocket<'a> {
    fn new(socket: &'a UdpSocket) -> Self {
        Self {
            socket,
            registered: HashMap::new(),
            clients: HashMap::new(),
            tags: HashMap::new(),
        }
    }

    fn register_client(&mut self, client: HostAddress) {
        *self.registered.entry(client.with_port(0)).or_default() += 1;
    }

    fn unregister_client(&mut self, client: HostAddress) {
        let addr = client.with_port(0);
        if let Some(count) = self.registered.get_mut(&addr) {
            *count -= 1;
            if *count == 0 {
                self.registered.remove(&addr);
            }
        }
    }

    fn allow(&mut self, client: HostAddress) {
        *self.registered.entry(client.with_port(0)).or_default() += 1;
        *self.clients.entry(client.with_port(0)).or_default() += 1;
    }

    fn remove_client(&mut self, client: HostAddress) {
        self.unregister_client(client);
        let addr = client.with_port(0);
        if let Some(count) = self.clients.get_mut(&addr) {
            *count -= 1;
            if *count == 0 {
                self.clients.remove(&addr);
                self.tags
                    .retain(|peer, _| HostAddress::from(*peer) != client);
            }
        }
    }

    fn accept(&mut self, peer: SocketAddr) {
        if let Some(tag) = self.tags.get_mut(&peer) {
            tag.handshake.accept();
        }
    }

    fn discard(&mut self, peer: SocketAddr) {
        self.tags.remove(&peer);
    }

    fn retain_peers(&mut self, live: &HashSet<SocketAddr>) {
        self.tags.retain(|peer, _| live.contains(peer));
    }
}

// The ENet Host uses no checksum or compression. VERIFY_CONNECT
// is its first command in a server handshake datagram. A timestamp adds two
// bytes to the header. Inspect only datagrams produced by the local Host.
fn verification(packet: &[u8]) -> bool {
    let Some(flags) = packet.first() else {
        return false;
    };
    let header = if flags & 0x80 != 0 { 4 } else { 2 };
    packet
        .get(header)
        .is_some_and(|command| command & 0x0f == 3)
}

impl Socket for ControlSocket<'_> {
    type Address = SocketAddr;
    type Error = io::Error;

    fn init(&mut self, _: SocketOptions) -> io::Result<()> {
        self.socket.set_nonblocking(true)?;
        self.socket.set_broadcast(true)
    }

    fn send(&mut self, peer: SocketAddr, packet: &[u8]) -> io::Result<usize> {
        let addr = HostAddress::from(peer).with_port(0);
        if !self.registered.contains_key(&addr) {
            return Ok(packet.len());
        }
        let verify = self.clients.contains_key(&addr) && verification(packet);
        let mut tag = verify.then(|| {
            self.tags.entry(peer).or_insert_with(|| PeerQos {
                handshake: Handshake::Starting,
                flow: None,
            })
        });
        if let Some(tag) = tag.as_deref_mut() {
            match tag.handshake.before_verification() {
                Decision::Register => {
                    tag.flow = Flow::enable(self.socket, peer, Traffic::Control, true);
                }
                Decision::Keep => {}
                Decision::Remove => {
                    tag.flow = None;
                    eprintln!("ENet control handshake retry without qWAVE");
                }
            }
        }
        match self.socket.send_to(packet, peer) {
            Ok(size) => {
                if size == packet.len() {
                    if let Some(tag) = tag {
                        tag.handshake.sent();
                    }
                }
                Ok(size)
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(0),
            Err(error) => Err(error),
        }
    }

    fn receive(
        &mut self,
        buffer: &mut [u8; MTU_MAX],
    ) -> io::Result<Option<(SocketAddr, PacketReceived)>> {
        // Return to the dispatcher regularly so session commands and timers can run
        // even when the socket has a backlog of unrelated datagrams.
        for _ in 0..32 {
            match self.socket.recv_from(buffer) {
                Ok((size, peer)) => {
                    if !self
                        .registered
                        .contains_key(&HostAddress::from(peer).with_port(0))
                    {
                        continue;
                    }
                    return Ok(Some((peer, PacketReceived::Complete(size))));
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock
                            | io::ErrorKind::ConnectionReset
                            | io::ErrorKind::ConnectionRefused
                            | io::ErrorKind::Interrupted
                    ) || error.raw_os_error() == Some(10040) =>
                {
                    return Ok(None);
                }
                Err(error) => return Err(error),
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusty_enet::{Event, Host, HostSettings, Packet};
    use std::{cell::Cell, rc::Rc, time::Duration};

    struct DropVerification(UdpSocket, usize);

    impl Socket for DropVerification {
        type Address = SocketAddr;
        type Error = io::Error;

        fn init(&mut self, options: SocketOptions) -> io::Result<()> {
            self.0.init(options)
        }

        fn send(&mut self, peer: SocketAddr, packet: &[u8]) -> io::Result<usize> {
            Socket::send(&mut self.0, peer, packet)
        }

        fn receive(
            &mut self,
            buffer: &mut [u8; MTU_MAX],
        ) -> io::Result<Option<(SocketAddr, PacketReceived)>> {
            let received = self.0.receive(buffer)?;
            if let Some((_, PacketReceived::Complete(size))) = received {
                if self.1 < 3 && verification(&buffer[..size]) {
                    self.1 += 1;
                    return Ok(None);
                }
            }
            Ok(received)
        }
    }

    #[test]
    fn enet_connects_after_three_verification_replies_are_lost() {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let address = socket.local_addr().unwrap();
        let now = Rc::new(Cell::new(Duration::ZERO));
        let settings = || {
            let now = now.clone();
            HostSettings {
                peer_limit: 2,
                time: Box::new(move || now.get()),
                ..Default::default()
            }
        };
        let mut server = Host::new(ControlSocket::new(&socket), settings()).unwrap();
        server.socket_mut().allow(address.into());
        let udp = UdpSocket::bind("127.0.0.1:0").unwrap();
        let client_addr = udp.local_addr().unwrap();
        let mut client = Host::new(DropVerification(udp, 0), settings()).unwrap();
        let unaffected_socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let unaffected_addr = unaffected_socket.local_addr().unwrap();
        let mut unaffected = Host::new(unaffected_socket, settings()).unwrap();
        unaffected.connect(address, 1, 456).unwrap();
        client.connect(address, 1, 123).unwrap();
        let mut recovered = false;
        let mut unaffected_arrived = false;
        for tick in 0..1200 {
            now.set(Duration::from_millis(tick * 10));
            while let Some(event) = client.service().unwrap() {
                if let Event::Connect { peer, .. } = event {
                    peer.send(0, &Packet::reliable(b"recovered".as_slice()))
                        .unwrap();
                }
            }
            while let Some(event) = unaffected.service().unwrap() {
                if let Event::Connect { peer, .. } = event {
                    peer.send(0, &Packet::reliable(b"unaffected".as_slice()))
                        .unwrap();
                }
            }
            while let Some(event) = server.service().unwrap() {
                match event {
                    Event::Connect { peer, data } => {
                        let peer = peer.address().unwrap();
                        assert_eq!(
                            peer,
                            if data == 123 {
                                client_addr
                            } else {
                                unaffected_addr
                            }
                        );
                        server.socket_mut().accept(peer);
                        match data {
                            123 => assert!(
                                server.socket().tags[&client_addr].handshake == Handshake::Untagged
                            ),
                            456 => assert!(
                                server.socket().tags[&unaffected_addr].handshake
                                    == Handshake::Confirmed
                            ),
                            _ => panic!("unknown connect data"),
                        }
                    }
                    Event::Receive { peer, packet, .. } => {
                        if peer.address() == Some(client_addr) {
                            assert_eq!(packet.data(), b"recovered");
                            recovered = true;
                        } else {
                            assert_eq!(peer.address(), Some(unaffected_addr));
                            assert_eq!(packet.data(), b"unaffected");
                            unaffected_arrived = true;
                        }
                    }
                    _ => {}
                }
            }
            if recovered && unaffected_arrived {
                assert_eq!(client.socket().1, 3);
                assert!(server.socket().tags[&client_addr].handshake == Handshake::Untagged);
                assert!(server.socket().tags[&unaffected_addr].handshake == Handshake::Confirmed);
                return;
            }
        }
        panic!(
            "ENet did not recover after losing {} responses",
            client.socket().1
        );
    }

    #[test]
    fn unauthenticated_connect_flood_cannot_exhaust_enet_peer_slots() {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let address = socket.local_addr().unwrap();
        let now = Rc::new(Cell::new(Duration::ZERO));
        let settings = |limit| {
            let now = now.clone();
            HostSettings {
                peer_limit: limit,
                time: Box::new(move || now.get()),
                ..Default::default()
            }
        };
        let mut server = Host::new(ControlSocket::new(&socket), settings(1)).unwrap();
        server.socket_mut().allow("127.0.0.1:0".parse::<SocketAddr>().unwrap().into());

        // Flood from 127.0.0.2 (unregistered IP) trying to grab the single ENet peer slot.
        let mut attackers = Vec::new();
        for i in 0..4 {
            if let Ok(atk_sock) = UdpSocket::bind("127.0.0.2:0") {
                let mut atk = Host::new(atk_sock, settings(1)).unwrap();
                atk.connect(address, 1, 900 + i).unwrap();
                let _ = atk.service();
                attackers.push(atk);
            }
        }
        let _ = server.service().unwrap();

        // Authorized 127.0.0.1 client must still connect immediately on peer_limit = 1.
        let legit_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        let legit_addr = legit_sock.local_addr().unwrap();
        let mut legit = Host::new(legit_sock, settings(1)).unwrap();
        legit.connect(address, 1, 777).unwrap();
        let mut connected = false;
        for tick in 1..20 {
            now.set(Duration::from_millis(tick * 10));
            let _ = legit.service().unwrap();
            while let Some(ev) = server.service().unwrap() {
                if let Event::Connect { peer, data } = ev {
                    assert_eq!((peer.address(), data), (Some(legit_addr), 777));
                    connected = true;
                }
            }
            if connected {
                return;
            }
        }
        panic!("Authorized client failed to connect under unauthenticated flood");
    }
}
