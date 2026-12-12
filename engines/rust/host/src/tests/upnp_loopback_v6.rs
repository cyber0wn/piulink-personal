use super::*;
use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    sync::Mutex,
};

const BASE: u16 = 47989;

type Pinholes = HashMap<(u16, u8), (u16, u32)>;

struct Fixture {
    enabled: bool,
    allowed: bool,
    reject: Option<u16>,
    malformed: Option<u16>,
    pinholes: Pinholes,
    calls: Vec<(u16, u8, u32)>,
}

fn field<'a>(xml: &'a str, name: &str) -> &'a str {
    let start = format!("<{name}>");
    let end = format!("</{name}>");
    xml.split_once(&start)
        .unwrap()
        .1
        .split_once(&end)
        .unwrap()
        .0
}

fn answer(mut connection: TcpStream, fixture: &Mutex<Fixture>) {
    assert_eq!(connection.peer_addr().unwrap().ip(), Ipv6Addr::LOCALHOST);
    connection.set_nonblocking(false).unwrap();
    connection
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    let mut reader = BufReader::new(&connection);
    let mut request = String::new();
    if reader.read_line(&mut request).unwrap() == 0 {
        return;
    }
    let mut action = None;
    let mut length = 0;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        if line.trim().is_empty() {
            break;
        }
        let (name, value) = line.trim().split_once(':').unwrap();
        if name.eq_ignore_ascii_case("SOAPAction") {
            let (service, kind) = value.trim().trim_matches('"').split_once('#').unwrap();
            assert_eq!(service, FIREWALL);
            action = Some(kind.to_owned());
        }
        if name.eq_ignore_ascii_case("Content-Length") {
            length = value.trim().parse().unwrap();
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    let body = std::str::from_utf8(&body).unwrap();
    let mut code = 200;
    let result = if let Some(action) = action {
        assert!(request.starts_with("POST /v6/control "), "{request}");
        let mut fixture = fixture.lock().unwrap();
        let reply = match action.as_str() {
            "GetFirewallStatus" => format!("<FirewallEnabled>{}</FirewallEnabled><InboundPinholeAllowed>{}</InboundPinholeAllowed>", u8::from(fixture.enabled), u8::from(fixture.allowed)),
            "AddPinhole" => {
                assert!(fixture.enabled && fixture.allowed);
                assert_eq!(field(body, "RemoteHost"), "");
                assert_eq!(field(body, "RemotePort"), "0");
                assert_eq!(field(body, "InternalClient"), "::1");
                let port = field(body, "InternalPort").parse().unwrap();
                let protocol = field(body, "Protocol").parse().unwrap();
                let lease = field(body, "LeaseTime").parse().unwrap();
                assert_eq!(lease, 3600);
                let mapping = upnp_policy::mappings(BASE).into_iter().find(|mapping| mapping.port == port).unwrap();
                assert_eq!(protocol, if mapping.protocol == "TCP" { 6 } else { 17 });
                fixture.calls.push((port, protocol, lease));
                if fixture.reject == Some(port) {
                    code = 500;
                    "<errorCode>606</errorCode>".into()
                } else if fixture.malformed == Some(port) {
                    "<UniqueID>65536</UniqueID>".into()
                } else {
                    let next = 200 + fixture.pinholes.len() as u16;
                    let (id, renewals) = fixture.pinholes.entry((port, protocol)).or_insert((next, 0));
                    *renewals += 1;
                    format!("<UniqueID>{id}</UniqueID>")
                }
            }
            _ => panic!("unexpected firewall command {action}"),
        };
        format!("<s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\"><s:Body>\
            <u:{action}Response xmlns:u=\"{FIREWALL}\">{reply}</u:{action}Response></s:Body></s:Envelope>")
    } else {
        assert!(request.starts_with("GET /v6/device.xml "), "{request}");
        format!(
            "<root xmlns=\"urn:schemas-upnp-org:device-1-0\"><device>\
            <deviceType>{IGD}2</deviceType><deviceList><device><serviceList><service>\
            <serviceType>{FIREWALL}</serviceType><controlURL>control</controlURL>\
            </service></serviceList></device></deviceList></device></root>"
        )
    };
    write!(
        connection,
        "HTTP/1.1 {code} Fixture\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{result}",
        result.len()
    )
    .unwrap();
}

#[test]
fn upnp_v6_loopback_discovers_and_renews_only_the_six_timed_tuples() {
    let tcp = TcpListener::bind("[::1]:0").unwrap();
    let udp = UdpSocket::bind("[::1]:0").unwrap();
    tcp.set_nonblocking(true).unwrap();
    udp.set_nonblocking(true).unwrap();
    let SocketAddr::V6(target) = udp.local_addr().unwrap() else {
        unreachable!()
    };
    let fixture = Mutex::new(Fixture {
        enabled: false,
        allowed: true,
        reject: Some(BASE + 9),
        malformed: Some(BASE + 10),
        pinholes: HashMap::from([((9001, 6), (9, 0))]),
        calls: Vec::new(),
    });
    let done = AtomicBool::new(false);
    thread::scope(|scope| {
        let router = scope.spawn(|| {
            let mut packet = [0; 2048];
            while !done.load(Ordering::Acquire) {
                if let Ok((len, from)) = udp.recv_from(&mut packet) {
                    assert_eq!(from.ip(), Ipv6Addr::LOCALHOST);
                    assert!(packet[..len].starts_with(b"M-SEARCH * HTTP/1.1\r\nHOST: [::1]:"));
                    let tcp_port = tcp.local_addr().unwrap().port();
                    let location = format!("http://[::1]:{tcp_port}/v6/device.xml");
                    udp.send_to(
                        format!("HTTP/1.1 200 OK\r\nLocation: {location}\r\n\r\n").as_bytes(),
                        from,
                    )
                    .unwrap();
                }
                if let Ok((connection, _)) = tcp.accept() {
                    answer(connection, &fixture);
                }
                thread::sleep(Duration::from_millis(2));
            }
        });
        let mut completion = Vec::new();
        let source = SocketAddrV6::new(Ipv6Addr::LOCALHOST, 0, 0, 0);
        let cycle = || {
            refresh_with(
                vec![Interface { source, target }],
                &upnp_policy::mappings(BASE),
                &AtomicBool::new(false),
            )
        };
        completion.push(cycle());
        fixture.lock().unwrap().enabled = true;
        completion.push(cycle());
        let first = fixture.lock().unwrap().pinholes.clone();
        {
            let mut router = fixture.lock().unwrap();
            router.reject = None;
            router.malformed = None;
        }
        completion.push(cycle());
        fixture.lock().unwrap().allowed = false;
        completion.push(cycle());
        done.store(true, Ordering::Release);
        router.join().unwrap();
        assert_eq!(
            completion
                .into_iter()
                .map(Result::unwrap)
                .collect::<Vec<_>>(),
            [0, 4, 6, 0]
        );
        let router = fixture.lock().unwrap();
        assert_eq!(router.calls.len(), 12);
        assert_eq!(router.pinholes.len(), 7);
        assert_eq!(router.pinholes[&(9001, 6)], (9, 0));
        for (tuple, (id, count)) in first {
            if tuple.0 != 9001 {
                assert_eq!(router.pinholes[&tuple], (id, count + 1));
            }
        }
    });
}

#[test]
fn upnp_v6_discovery_stops_when_a_gateway_never_answers() {
    let udp = UdpSocket::bind("[::1]:0").unwrap();
    udp.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
    let SocketAddr::V6(target) = udp.local_addr().unwrap() else {
        unreachable!()
    };
    let source = SocketAddrV6::new(Ipv6Addr::LOCALHOST, 0, 0, 0);
    let stop = AtomicBool::new(false);
    thread::scope(|scope| {
        let worker = scope.spawn(|| discover(vec![Interface { source, target }], &stop));
        let mut packet = [0; 2048];
        assert!(udp.recv_from(&mut packet).is_ok());
        let canceled = Instant::now();
        stop.store(true, Ordering::Release);
        assert!(worker.join().unwrap().is_err());
        assert!(canceled.elapsed() < Duration::from_millis(600));
    });
}

#[test]
fn upnp_v6_link_local_uses_the_receive_interface_scope() {
    let interface = Interface {
        source: "[2001:db8::7]:0".parse().unwrap(),
        target: "[ff02::c%12]:1900".parse().unwrap(),
    };
    let peer = interface
        .responder("[fe80::1]:1900".parse().unwrap())
        .unwrap();
    assert_eq!(peer.scope_id(), 12);
    assert!(interface
        .responder("[fe80::1%13]:1900".parse().unwrap())
        .is_none());
    let advertised = b"HTTP/1.1 200 OK\r\nLocation: http://[fe80::1%2517]:80/desc.xml\r\n\r\n";
    let validated = upnp_gateway::description_url(advertised, (*peer.ip()).into()).unwrap();
    assert_eq!(validated.to_string(), "http://[fe80::1]:80/desc.xml");
    let other = b"HTTP/1.1 200 OK\r\nLocation: http://[fe80::2]:80/desc.xml\r\n\r\n";
    assert!(upnp_gateway::description_url(other, (*peer.ip()).into()).is_err());
}

#[test]
fn upnp_v6_stalled_http_peer_is_bounded() {
    let tcp = TcpListener::bind("[::1]:0").unwrap();
    tcp.set_nonblocking(true).unwrap();
    let SocketAddr::V6(peer) = tcp.local_addr().unwrap() else {
        unreachable!()
    };
    let done = AtomicBool::new(false);
    let accepted = AtomicBool::new(false);
    thread::scope(|scope| {
        scope.spawn(|| {
            let mut silent = None;
            while !done.load(Ordering::Acquire) {
                if silent.is_none() {
                    if let Ok((stream, _)) = tcp.accept() {
                        accepted.store(true, Ordering::Release);
                        silent = Some(stream);
                    }
                }
                thread::sleep(Duration::from_millis(5));
            }
        });
        let agent = upnp_v6_http::agent(SocketAddrV6::new(Ipv6Addr::LOCALHOST, 0, 0, 0), peer);
        let started = Instant::now();
        let result = agent.get(format!("http://{peer}/unresponsive")).call();
        let elapsed = started.elapsed();
        done.store(true, Ordering::Release);
        assert!(accepted.load(Ordering::Acquire));
        assert!(matches!(result, Err(ureq::Error::Timeout(_))));
        assert!(elapsed < Duration::from_millis(1500), "elapsed {elapsed:?}");
    });
}
