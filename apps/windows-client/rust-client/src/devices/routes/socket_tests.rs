//! Run on Windows with PIULINK_ROUTE_TEST_IPV4 set to an IPv4 address already
//! assigned to the computer, preferably a host-only virtual adapter.
//! cargo test --locked --lib devices::routes::socket_tests::paired_routes_use_real_sockets -- --ignored --exact --nocapture
//! The subprocess only uses ephemeral ports and a disposable LocalAppData root.

use super::*;
use crate::{
    commands::{Action, Backend, Reply},
    native_session::identity::route_socket_fixture,
};
use serde_json::json;
use std::{
    env, fs,
    io::{self, BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    path::PathBuf,
    process::Command,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    thread::{self, JoinHandle},
};

const TEST: &str = "devices::routes::socket_tests::paired_routes_use_real_sockets";
const BIND: &str = "PIULINK_ROUTE_TEST_IPV4";
const CHILD: &str = "PIULINK_ROUTE_TEST_CHILD";
const TEMP_PREFIX: &str = "piulink-paired-route-sockets-";

#[test]
#[ignore = "binds a fixture to an existing local IPv4 address; set PIULINK_ROUTE_TEST_IPV4"]
fn paired_routes_use_real_sockets() {
    if env::var_os(CHILD).is_some() {
        verify_child();
        return;
    }

    let ip: Ipv4Addr = env::var(BIND)
        .expect("set PIULINK_ROUTE_TEST_IPV4 to an existing local private IPv4 address")
        .parse()
        .expect("fixture bind address must be IPv4");
    assert!(ip.is_private(), "use an existing private IPv4 address");
    let state = FixtureState::new();
    let result = Command::new(env::current_exe().unwrap())
        .args(["--ignored", "--exact", TEST, "--nocapture"])
        .env(CHILD, "1")
        .env("LOCALAPPDATA", &state.0)
        .output()
        .expect("could not run the isolated route test process");
    print!("{}", String::from_utf8_lossy(&result.stdout));
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

struct FixtureState(PathBuf);

impl FixtureState {
    fn new() -> Self {
        let path = env::temp_dir().join(format!("{TEMP_PREFIX}{}", Uuid::new_v4().simple()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for FixtureState {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

struct Listener {
    address: SocketAddr,
    requests: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Listener {
    fn start(bind: Ipv4Addr, serve: impl Fn(TcpStream) + Send + 'static) -> Self {
        let listener = TcpListener::bind((bind, 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let requests = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let worker_requests = requests.clone();
        let worker_stop = stop.clone();
        let thread = thread::spawn(move || {
            while !worker_stop.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((socket, _)) => {
                        socket.set_nonblocking(false).unwrap();
                        socket
                            .set_read_timeout(Some(Duration::from_secs(3)))
                            .unwrap();
                        socket
                            .set_write_timeout(Some(Duration::from_secs(3)))
                            .unwrap();
                        worker_requests.fetch_add(1, Ordering::Release);
                        serve(socket);
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => panic!("local fixture listener failed: {error}"),
                }
            }
        });
        Self {
            address,
            requests,
            stop,
            thread: Some(thread),
        }
    }

    fn accepts(&self) -> usize {
        self.requests.load(Ordering::Acquire)
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.thread.take().unwrap().join().unwrap();
    }
}

struct HostEndpoint {
    discovery: Listener,
    secure: Listener,
}

impl HostEndpoint {
    fn start(
        bind: Ipv4Addr,
        advertised_host: Uuid,
        paired_host: Uuid,
        tls: Arc<rustls::ServerConfig>,
        app: &str,
        app_id: u32,
    ) -> Self {
        let status = format!(
            "<root status_code=\"200\"><uniqueid>{paired_host}</uniqueid><PairStatus>1</PairStatus></root>"
        );
        let apps = format!(
            "<root status_code=\"200\"><App><AppTitle>{app}</AppTitle><ID>{app_id}</ID></App></root>"
        );
        let secure = Listener::start(bind, move |socket| {
            let session = rustls::ServerConnection::new(tls.clone()).unwrap();
            let socket = rustls::StreamOwned::new(session, socket);
            // The wrong-certificate fixture is expected to fail the handshake.
            let _ = serve_request(socket, |path| {
                if path.starts_with("/serverinfo?") {
                    Some(status.as_str())
                } else if path.starts_with("/applist?") {
                    Some(apps.as_str())
                } else {
                    None
                }
            });
        });
        let https = secure.address.port();
        let advert = format!(
            "<root status_code=\"200\"><uniqueid>{advertised_host}</uniqueid><HttpsPort>{https}</HttpsPort></root>"
        );
        let discovery = Listener::start(bind, move |socket| {
            // Another verified route can win and cancel this probe after connect.
            let _ = serve_request(socket, |path| {
                (path == "/serverinfo").then_some(advert.as_str())
            });
        });
        Self { discovery, secure }
    }
}

fn serve_request<'a>(
    mut stream: impl Read + Write,
    response: impl FnOnce(&str) -> Option<&'a str>,
) -> io::Result<()> {
    let mut reader = BufReader::new(&mut stream);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let mut fields = line.split_whitespace();
    if fields.next() != Some("GET") {
        return Err(io::Error::other("expected a GET request"));
    }
    let body = response(fields.next().unwrap_or_default())
        .ok_or_else(|| io::Error::other("unexpected fixture request path"))?;
    for _ in 0..64 {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        if line == "\r\n" {
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )?;
            return stream.flush();
        }
    }
    Err(io::Error::other("incomplete fixture request"))
}

fn verify_child() {
    let appdata = PathBuf::from(env::var_os("LOCALAPPDATA").unwrap());
    assert_eq!(
        appdata.parent().unwrap().canonicalize().unwrap(),
        env::temp_dir().canonicalize().unwrap(),
        "the child never uses the user's actual LocalAppData"
    );
    assert!(appdata
        .file_name()
        .unwrap()
        .to_string_lossy()
        .starts_with(TEMP_PREFIX));
    assert!(fs::read_dir(&appdata).unwrap().next().is_none());

    let bind: Ipv4Addr = env::var(BIND).unwrap().parse().unwrap();
    assert!(bind.is_private());
    let host = Uuid::new_v4();
    let (paired_tls, wrong_tls, pin) = route_socket_fixture::install(host);
    let primary = HostEndpoint::start(bind, host, host, paired_tls.clone(), "Primary", 11);
    let backup = HostEndpoint::start(bind, host, host, paired_tls.clone(), "Backup", 22);
    let impostor = HostEndpoint::start(bind, host, host, wrong_tls, "Forged", 33);
    let wrong_host = HostEndpoint::start(bind, host, Uuid::new_v4(), paired_tls, "Wrong UUID", 44);
    let profile = Uuid::new_v4().to_string();
    let primary_id = Uuid::new_v4();
    let backup_id = Uuid::new_v4();
    let impostor_id = Uuid::new_v4();
    let wrong_host_id = Uuid::new_v4();

    let route = |id: Uuid, endpoint: &HostEndpoint| {
        json!({
            "id": id.to_string(),
            "label": "",
            "lastUsed": "2026-12-01T00:00:00Z",
            "confirmedUsed": true,
            "destination": {"kind": "direct", "address": endpoint.discovery.address.to_string()}
        })
    };
    let primary_address = primary.discovery.address;
    let data_file = appdata
        .join("ATIPiu Labs")
        .join("PiuLink Client")
        .join("hosts.json");
    fs::create_dir_all(data_file.parent().unwrap()).unwrap();
    fs::write(
        &data_file,
        serde_json::to_vec_pretty(&json!([{
            "id": profile,
            "name": "Isolated PiuLink socket fixture",
            "address": primary_address.to_string(),
            "connectionRoutes": {
                "active": primary_id.to_string(),
                "hostId": host.to_string(),
                "fixed": false,
                "routes": [
                    route(primary_id, &primary),
                    route(backup_id, &backup),
                    route(impostor_id, &impostor),
                    route(wrong_host_id, &wrong_host)
                ]
            }
        }]))
        .unwrap(),
    )
    .unwrap();

    let cancel = AtomicBool::new(false);
    let verify = |selection: StreamRoute, id: Uuid, address: SocketAddr| {
        assert_eq!(selection.route_id, Some(id));
        assert_eq!(selection.address, address.to_string());
        assert!(selection.tunnel.is_none());
        let peer = selection.paired_peer.unwrap();
        assert_eq!(peer.peer_addr(), address);
        assert_eq!(peer.host_id().parse::<Uuid>().unwrap(), host);
        assert_eq!(peer.pinned_host_fingerprint(), pin);
    };
    verify(
        resolve_for_stream(&profile, &cancel).unwrap(),
        primary_id,
        primary_address,
    );
    assert_eq!(primary.secure.accepts(), 1);
    assert_eq!(backup.discovery.accepts(), 0);
    assert_eq!(impostor.discovery.accepts(), 0);
    assert_eq!(wrong_host.discovery.accepts(), 0);

    drop(primary);
    assert!(TcpStream::connect_timeout(&primary_address, Duration::from_secs(1)).is_err());
    verify(
        resolve_for_stream(&profile, &cancel).unwrap(),
        backup_id,
        backup.discovery.address,
    );

    let snapshot = fs::read(&data_file).unwrap();
    let backup_before = backup.discovery.accepts();
    assert!(resolve_explicit_for_stream(&profile, primary_id, &cancel).is_err());
    assert_eq!(
        backup.discovery.accepts(),
        backup_before,
        "explicit selection never fails over"
    );
    verify(
        resolve_explicit_for_stream(&profile, backup_id, &cancel).unwrap(),
        backup_id,
        backup.discovery.address,
    );
    let forged = resolve_explicit_for_stream(&profile, impostor_id, &cancel);
    assert!(forged.err().unwrap().contains("证书与已配对记录不符"));
    assert!(
        impostor.secure.accepts() > 0,
        "wrong certificate reached real TLS"
    );
    let other = resolve_explicit_for_stream(&profile, wrong_host_id, &cancel);
    assert_eq!(other.err().as_deref(), Some(WRONG_HOST));
    assert!(
        wrong_host.secure.accepts() > 0,
        "wrong UUID reached pinned HTTPS"
    );

    let reply = Backend::call(Action::Apps(profile.clone()), &cancel, |_, _| {
        panic!("paired read-only app inventory must never prompt");
    })
    .unwrap();
    let Reply::Apps {
        host_id,
        items: apps,
    } = reply
    else {
        panic!("expected runtime application inventory");
    };
    assert_eq!(apps.len(), 1);
    assert_eq!(apps[0].id, Some(22));
    assert_eq!(apps[0].name, "Backup");
    assert_eq!(host_id, host.to_string());
    assert_eq!(fs::read(&data_file).unwrap(), snapshot);
    for (favorite, app) in [(true, Some(22)), (false, None)] {
        let reply = Backend::call(
            Action::SetAppFavorite {
                profile: profile.parse().unwrap(),
                host_id: host_id.clone(),
                app_id: 22,
                favorite,
            },
            &cancel,
            |_, _| panic!("editing local favorites must never prompt"),
        )
        .unwrap();
        let Reply::AppFavoriteSaved {
            device,
            favorite: saved,
        } = reply
        else {
            panic!("expected saved application favorite");
        };
        let store = device.favorite_apps.unwrap();
        assert_eq!(
            store.get(&host_id).and_then(|ids| ids.first().copied()),
            app
        );
        assert_eq!(saved, favorite);
    }

    set_fixed(&profile, true, &cancel).unwrap();
    let before_fixed = fs::read(&data_file).unwrap();
    let backup_before = backup.discovery.accepts();
    assert!(resolve_for_stream(&profile, &cancel).is_err());
    assert_eq!(backup.discovery.accepts(), backup_before);
    verify(
        resolve_explicit_for_stream(&profile, backup_id, &cancel).unwrap(),
        backup_id,
        backup.discovery.address,
    );
    assert_eq!(fs::read(&data_file).unwrap(), before_fixed);

    set_fixed(&profile, false, &cancel).unwrap();
    drop(backup);
    let untrusted_before = impostor.secure.accepts();
    let other_before = wrong_host.secure.accepts();
    assert!(resolve_for_stream(&profile, &cancel).is_err());
    assert!(impostor.secure.accepts() > untrusted_before);
    assert!(wrong_host.secure.accepts() > other_before);
    println!(
        "Socket route proof: live primary selected; stopped primary fails over to pinned backup; explicit route is exact; wrong certificate and UUID rejected in both modes; fixed mode preserved; runtime app inventory returned Backup (22) and its favorite was saved and removed."
    );
}
