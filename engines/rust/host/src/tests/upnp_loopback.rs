use super::*;
use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream, UdpSocket},
    time::Instant,
};

const BASE: u16 = 47989;

type Ports = HashMap<(u16, String), (Ipv4Addr, String, u32)>;

#[derive(Default)]
struct Router {
    ports: Ports,
    commands: Vec<(String, u16, Option<u32>)>,
}

fn xml_field<'a>(xml: &'a str, name: &str) -> &'a str {
    let start = format!("<{name}>");
    let end = format!("</{name}>");
    xml.split_once(&start)
        .unwrap()
        .1
        .split_once(&end)
        .unwrap()
        .0
}

fn wrap(value: &str) -> String {
    format!("<s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\"><s:Body>{value}</s:Body></s:Envelope>")
}

fn fault(code: u16) -> (u16, String) {
    (500, wrap(&format!("<s:Fault><detail><UPnPError xmlns=\"urn:schemas-upnp-org:control-1-0\"><errorCode>{code}</errorCode></UPnPError></detail></s:Fault>")))
}

fn response(name: &str, args: &str) -> (u16, String) {
    (200, wrap(&format!("<u:{name}Response xmlns:u=\"urn:schemas-upnp-org:service:WANIPConnection:1\">{args}</u:{name}Response>")))
}

fn answer(mut tcp: TcpStream, router: &Mutex<Router>) {
    tcp.set_nonblocking(false).unwrap();
    tcp.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let mut reader = BufReader::new(&tcp);
    let mut request = String::new();
    if reader.read_line(&mut request).unwrap() == 0 {
        return;
    }
    let mut length = 0;
    let mut action = None;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        if line.trim().is_empty() {
            break;
        }
        let (name, value) = line.trim().split_once(':').unwrap();
        if name.eq_ignore_ascii_case("Content-Length") {
            length = value.trim().parse().unwrap();
        }
        if name.eq_ignore_ascii_case("SOAPAction") {
            action = Some(
                value
                    .trim()
                    .trim_matches('"')
                    .split_once('#')
                    .unwrap()
                    .1
                    .to_owned(),
            );
        }
    }
    let (code, body) = if let Some(action) = action {
        assert!(request.starts_with("POST /upnp/control "));
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        let body = std::str::from_utf8(&body).unwrap();
        let port = xml_field(body, "NewExternalPort").parse().unwrap();
        let protocol = xml_field(body, "NewProtocol").to_owned();
        assert_eq!(xml_field(body, "NewRemoteHost"), "");
        let mut router = router.lock().unwrap();
        match action.as_str() {
            "GetSpecificPortMappingEntry" => {
                router.commands.push((action.clone(), port, None));
                match router.ports.get(&(port, protocol)) {
                    _ if port == BASE + 11 => fault(606),
                    None => fault(714),
                    Some((ip, name, lease)) => response(&action, &format!("\
                        <NewInternalPort>{port}</NewInternalPort><NewInternalClient>{ip}</NewInternalClient>\
                        <NewEnabled>true</NewEnabled><NewPortMappingDescription>{name}</NewPortMappingDescription>\
                        <NewLeaseDuration>{lease}</NewLeaseDuration>")),
                }
            }
            "AddPortMapping" => {
                let lease = xml_field(body, "NewLeaseDuration").parse().unwrap();
                assert_eq!(xml_field(body, "NewInternalPort"), port.to_string());
                assert_eq!(xml_field(body, "NewInternalClient"), "127.0.0.1");
                router.commands.push((action.clone(), port, Some(lease)));
                if port == BASE + 21 && lease != 0 {
                    fault(725)
                } else {
                    let name = xml_field(body, "NewPortMappingDescription").to_owned();
                    router
                        .ports
                        .insert((port, protocol), (Ipv4Addr::LOCALHOST, name, lease));
                    response(&action, "")
                }
            }
            "DeletePortMapping" => {
                router.commands.push((action.clone(), port, None));
                router.ports.remove(&(port, protocol)).unwrap();
                response(&action, "")
            }
            _ => panic!("unexpected gateway action {action}"),
        }
    } else {
        assert!(request.starts_with("GET /upnp/gateway.xml "));
        (
            200,
            "<root xmlns=\"urn:schemas-upnp-org:device-1-0\"><device>\
            <deviceType>urn:schemas-upnp-org:device:InternetGatewayDevice:1</deviceType>\
            <serviceList><service>\
            <serviceType>urn:schemas-upnp-org:service:WANIPConnection:1</serviceType>\
            <controlURL>control</controlURL></service></serviceList></device></root>"
                .into(),
        )
    };
    write!(
        tcp,
        "HTTP/1.1 {code} Fixture\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
}

#[test]
fn loopback_gateway_maps_refreshes_and_cleans_only_owned_stream_ports() {
    let tcp = TcpListener::bind("127.0.0.1:0").unwrap();
    let udp = UdpSocket::bind("127.0.0.1:0").unwrap();
    tcp.set_nonblocking(true).unwrap();
    udp.set_nonblocking(true).unwrap();
    let ip = Ipv4Addr::LOCALHOST;
    let mut router = Router::default();
    router.ports.insert(
        (BASE + 9, "UDP".into()),
        (Ipv4Addr::new(127, 0, 0, 2), "Other host".into(), 0),
    );
    router
        .ports
        .insert((BASE - 5, "TCP".into()), (ip, "Manually managed".into(), 0));
    let router = Mutex::new(router);
    let done = AtomicBool::new(false);
    thread::scope(|scope| {
        scope.spawn(|| {
            let mut request = [0; 2048];
            while !done.load(Ordering::Acquire) {
                if let Ok((len, from)) = udp.recv_from(&mut request) {
                    assert!(request[..len].starts_with(b"M-SEARCH * HTTP/1.1\r\n"));
                    let location = format!("http://{}/upnp/gateway.xml", tcp.local_addr().unwrap());
                    udp.send_to(
                        format!("HTTP/1.1 200 OK\r\nLocation: {location}\r\n\r\n").as_bytes(),
                        from,
                    )
                    .unwrap();
                }
                if let Ok((conn, _)) = tcp.accept() {
                    answer(conn, &router);
                }
                thread::sleep(Duration::from_millis(2));
            }
        });
        let SocketAddr::V4(gateway) = udp.local_addr().unwrap() else {
            unreachable!()
        };
        let worker = Worker::start_at(ip, BASE, gateway, Duration::from_millis(40)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(4);
        let refreshed = loop {
            let mut router = router.lock().unwrap();
            let refreshed = router
                .commands
                .iter()
                .filter(|(action, port, _)| action == "AddPortMapping" && *port == BASE)
                .count()
                >= 2;
            if refreshed {
                // A different owner replaced a port after the Host had acquired it.
                router
                    .ports
                    .insert((BASE, "TCP".into()), (ip, "Replaced".into(), 0));
                break true;
            }
            if Instant::now() >= deadline {
                break false;
            }
            drop(router);
            thread::sleep(Duration::from_millis(8));
        };
        worker.stop();
        done.store(true, Ordering::Release);
        assert!(refreshed);
    });
    let router = router.into_inner().unwrap();
    let changes = router
        .commands
        .iter()
        .filter(|(action, _, _)| action != "GetSpecificPortMappingEntry");
    assert!(changes
        .clone()
        .all(|(_, port, _)| [BASE, BASE + 10, BASE + 21].contains(port)));
    assert!(changes
        .clone()
        .any(|(action, port, lease)| action == "AddPortMapping"
            && *port == BASE + 21
            && *lease == Some(0)));
    assert!(changes
        .clone()
        .any(|(action, port, lease)| action == "AddPortMapping"
            && *port == BASE + 21
            && *lease == Some(3600)));
    assert!(changes
        .clone()
        .any(|(action, port, _)| action == "DeletePortMapping" && *port == BASE + 21));
    assert!(changes
        .clone()
        .all(|(action, port, _)| action != "DeletePortMapping" || *port != BASE));
    assert_eq!(router.ports.len(), 3);
}
