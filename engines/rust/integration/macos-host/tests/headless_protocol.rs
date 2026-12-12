//! Black-box protocol smoke test for the macOS Rust Host, without a desktop.
//! Run from macos-host with `cargo test --locked --test headless_protocol`.
#![cfg(target_os = "macos")]

use rustls::{
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{ring, verify_tls12_signature, verify_tls13_signature, WebPkiSupportedAlgorithms},
    pki_types::{CertificateDer, ServerName, UnixTime},
    ClientConfig, ClientConnection, DigitallySignedStruct, Error as TlsError, SignatureScheme,
    StreamOwned,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{mpsc, Arc, Mutex},
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

const CLIENT_ID: &str = "macos-headless-fixture";
const TIMEOUT: Duration = Duration::from_secs(8);

struct Host {
    child: Child,
    lines: mpsc::Receiver<String>,
    port: u16,
    id: Uuid,
}

impl Host {
    fn start(root: &Path, file_transfer: bool) -> Self {
        let capture = root.join("fixture-capture");
        fs::write(&capture, concat!(
            "#!/bin/sh\ncase \"$1\" in\n",
            "--encoder-capabilities) printf 'h264\\n';;\n",
            "--list-displays) printf '%s\\n' '[{\"id\":7,\"width\":1280,\"height\":720,\"main\":true}]';;\n",
            "*) exit 1;;\nesac\n",
        )).unwrap();
        fs::set_permissions(&capture, fs::Permissions::from_mode(0o700)).unwrap();
        let port = fresh_game_port();
        let executable = option_env!("CARGO_BIN_EXE_piulink-stream-host")
            .or(option_env!("CARGO_BIN_EXE_PiuLinkHost"))
            .expect("a macOS Host executable is built for this fixture");
        let mut command = Command::new(executable);
        command
            .args(["--bind", "127.0.0.1", "--name", "Headless protocol fixture"])
            .arg("--port")
            .arg(port.to_string())
            .arg("--capture")
            .arg(&capture)
            .arg("--profile")
            .arg(root.join("host"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        if file_transfer {
            command.arg("--file-inbox").arg(root.join("inbox"));
        }
        let mut child = command.spawn().unwrap();
        let output = child.stdout.take().unwrap();
        let (send, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                if send.send(line).is_err() {
                    break;
                }
            }
        });
        let mut host = Self {
            child,
            lines,
            port,
            id: Uuid::nil(),
        };
        let identity = host.line("Host identity ");
        host.id = identity["Host identity ".len()..].parse().unwrap();
        assert!(!host.id.is_nil());
        host.line(&format!("Host ready: 127.0.0.1:{port}"));
        host
    }

    fn line(&self, prefix: &str) -> String {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let line = self
                .lines
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|error| panic!("Host did not send {prefix:?}: {error}"));
            if line.starts_with(prefix) {
                return line;
            }
        }
    }

    fn send(&mut self, command: &str) {
        let input = self.child.stdin.as_mut().unwrap();
        writeln!(input, "{command}").unwrap();
        input.flush().unwrap();
    }

    fn devices(&mut self, command: &str) -> Value {
        let request = Uuid::new_v4();
        let (verb, rest) = command.split_once(' ').unwrap_or((command, ""));
        self.send(format!("{verb} {request} {rest}").trim_end());
        let prefix = format!("Device reply {request} ");
        let response: Value = serde_json::from_str(&self.line(&prefix)[prefix.len()..]).unwrap();
        assert_eq!(response["ok"], true);
        response["devices"].clone()
    }

    fn diagnostics(&mut self, args: &str) -> Value {
        let request = Uuid::new_v4();
        self.send(format!("diagnostics {request} {args}").trim_end());
        let prefix = format!("Diagnostics reply {request} ");
        serde_json::from_str(&self.line(&prefix)[prefix.len()..]).unwrap()
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        if let Some(mut input) = self.child.stdin.take() {
            let _ = writeln!(input, "quit").and_then(|()| input.flush());
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        while matches!(self.child.try_wait(), Ok(None)) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn fresh_game_port() -> u16 {
    for _ in 0..50 {
        let address = Ipv4Addr::LOCALHOST;
        // Stay below macOS's default ephemeral range. A concurrent outbound
        // localhost connection could otherwise take one of the Host ports
        // between this probe and the child binding it.
        let port = 32_768 + rand::random::<u16>() % 12_000;
        if let (Ok(_http), Ok(_tls), Ok(_companion), Ok(_file)) = (
            TcpListener::bind((address, port)),
            TcpListener::bind((address, port - 5)),
            TcpListener::bind((address, port + 22)),
            TcpListener::bind((address, port + 23)),
        ) {
            return port;
        }
    }
    panic!("Could not select fresh isolated GameStream ports")
}

fn socket(port: u16) -> TcpStream {
    let socket = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    socket.set_read_timeout(Some(TIMEOUT)).unwrap();
    socket.set_write_timeout(Some(TIMEOUT)).unwrap();
    socket
}

fn request(mut stream: impl Read + Write, wire: &str) -> io::Result<String> {
    stream.write_all(wire.as_bytes())?;
    stream.flush()?;
    let mut response = String::new();
    stream.read_to_string(&mut response)?;
    Ok(response)
}

fn get(stream: impl Read + Write, path: &str) -> io::Result<String> {
    request(
        stream,
        &format!("GET {path} HTTP/1.1\r\nHost: localhost\r\n\r\n"),
    )
}

fn body(response: &str) -> &str {
    response.split_once("\r\n\r\n").unwrap().1
}

fn field<'a>(xml: &'a str, tag: &str) -> &'a str {
    xml.split_once(&format!("<{tag}>"))
        .unwrap()
        .1
        .split_once(&format!("</{tag}>"))
        .unwrap()
        .0
}

fn assert_game_status(response: &str, status: u16) {
    assert!(response.starts_with("HTTP/1.1 200 OK\r\n"));
    assert!(body(response).contains(&format!("<root status_code=\"{status}\">")));
}

struct Client {
    pem: Vec<u8>,
    cert: CertificateDer<'static>,
    key_file: PathBuf,
}

impl Client {
    fn create(root: &Path, name: &str) -> Self {
        let cert_file = root.join(format!("{name}.pem"));
        let key_file = root.join(format!("{name}-key.pem"));
        let settings = root.join("client.cnf");
        fs::write(
            &settings,
            concat!(
                "[req]\ndistinguished_name=subject\nx509_extensions=extensions\n",
                "[subject]\n[extensions]\nbasicConstraints=critical,CA:FALSE\n",
                "keyUsage=critical,digitalSignature\nextendedKeyUsage=clientAuth\n",
            ),
        )
        .unwrap();
        assert!(Command::new("/usr/bin/openssl")
            .args(["req", "-new", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1", "-subj"])
            .arg(format!("/CN={name}"))
            .arg("-config")
            .arg(settings)
            .arg("-out")
            .arg(&cert_file)
            .arg("-keyout")
            .arg(&key_file)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success());
        let pem = fs::read(cert_file).unwrap();
        let cert = rustls_pemfile::certs(&mut pem.as_slice())
            .next()
            .unwrap()
            .unwrap();
        Self {
            pem,
            cert,
            key_file,
        }
    }

    fn configuration(&self, host_cert: CertificateDer<'static>) -> Arc<ClientConfig> {
        let provider = Arc::new(ring::default_provider());
        let pin = Pin(host_cert, provider.signature_verification_algorithms);
        let pem = fs::read(&self.key_file).unwrap();
        let key = rustls_pemfile::private_key(&mut pem.as_slice())
            .unwrap()
            .unwrap();
        Arc::new(
            ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .unwrap()
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(pin))
                .with_client_auth_cert(vec![self.cert.clone()], key)
                .unwrap(),
        )
    }
}

#[derive(Debug)]
struct Pin(CertificateDer<'static>, WebPkiSupportedAlgorithms);

impl ServerCertVerifier for Pin {
    fn verify_server_cert(
        &self,
        cert: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        if self.0.as_ref() == cert.as_ref() {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(TlsError::InvalidCertificate(
                rustls::CertificateError::ApplicationVerificationFailure,
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls12_signature(message, cert, signed, &self.1)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(message, cert, signed, &self.1)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.1.supported_schemes()
    }
}

#[derive(Debug)]
struct PinCapture(Mutex<Option<CertificateDer<'static>>>, WebPkiSupportedAlgorithms);

impl ServerCertVerifier for PinCapture {
    fn verify_server_cert(
        &self,
        cert: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        *self.0.lock().unwrap() = Some(cert.clone().into_owned());
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls12_signature(message, cert, signed, &self.1)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(message, cert, signed, &self.1)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.1.supported_schemes()
    }
}

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(*chunk.get(1).unwrap_or(&0));
        let b2 = u32::from(*chunk.get(2).unwrap_or(&0));
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn write_access_frame(stream: &mut impl Write, value: &Value) {
    let payload = value.to_string();
    stream
        .write_all(&(payload.len() as u32).to_be_bytes())
        .unwrap();
    stream.write_all(payload.as_bytes()).unwrap();
    stream.flush().unwrap();
}

fn read_access_frame(stream: &mut impl Read) -> Value {
    let mut header = [0u8; 4];
    stream.read_exact(&mut header).unwrap();
    let len = u32::from_be_bytes(header) as usize;
    let mut payload = vec![0u8; len];
    stream.read_exact(&mut payload).unwrap();
    serde_json::from_slice(&payload).unwrap()
}

fn enroll_device_access(
    host: &mut Host,
    root: &Path,
    client: &Client,
) -> (CertificateDer<'static>, String) {
    let companion = host.port + 22;
    let mut discover = socket(companion);
    discover.write_all(&[2]).unwrap();
    discover.flush().unwrap();
    let mut host_pin = String::new();
    discover.read_to_string(&mut host_pin).unwrap();
    assert_eq!(host_pin.len(), 64);

    let ec_key = root.join("device-access-p256.pem");
    let ec_spki = root.join("device-access-p256.spki");
    assert!(Command::new("/usr/bin/openssl")
        .args(["ecparam", "-name", "prime256v1", "-genkey", "-noout", "-out"])
        .arg(&ec_key)
        .status()
        .unwrap()
        .success());
    assert!(Command::new("/usr/bin/openssl")
        .args(["pkey", "-in"])
        .arg(&ec_key)
        .args(["-pubout", "-outform", "DER", "-out"])
        .arg(&ec_spki)
        .status()
        .unwrap()
        .success());
    let spki_bytes = fs::read(&ec_spki).unwrap();

    let provider = Arc::new(ring::default_provider());
    let capture = Arc::new(PinCapture(
        Mutex::new(None),
        provider.signature_verification_algorithms,
    ));
    let pem = fs::read(&client.key_file).unwrap();
    let key = rustls_pemfile::private_key(&mut pem.as_slice())
        .unwrap()
        .unwrap();
    let cfg = Arc::new(
        ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .dangerous()
            .with_custom_certificate_verifier(capture.clone())
            .with_client_auth_cert(vec![client.cert.clone()], key)
            .unwrap(),
    );

    let mut tcp = socket(companion);
    tcp.write_all(&[1]).unwrap();
    tcp.flush().unwrap();
    let conn = ClientConnection::new(cfg, "localhost".try_into().unwrap()).unwrap();
    let mut tls_stream = StreamOwned::new(conn, tcp);
    let challenge = read_access_frame(&mut tls_stream);
    let nonce = challenge["nonce"].as_str().unwrap();

    let owner_hex = hex::encode_upper(Sha256::digest(client.cert.as_ref()));
    let transcript = format!("piulink-device-access-v1\n{host_pin}\n{nonce}\n{owner_hex}");
    let transcript_path = root.join("transcript.txt");
    let sig_path = root.join("transcript.sig");
    fs::write(&transcript_path, transcript.as_bytes()).unwrap();
    assert!(Command::new("/usr/bin/openssl")
        .args(["dgst", "-sha256", "-sign"])
        .arg(&ec_key)
        .arg("-out")
        .arg(&sig_path)
        .arg(&transcript_path)
        .status()
        .unwrap()
        .success());
    let signature = fs::read(&sig_path).unwrap();

    write_access_frame(
        &mut tls_stream,
        &json!({
            "key": base64_encode(&spki_bytes),
            "signature": base64_encode(&signature),
            "name": "Headless fixture",
            "requestApproval": true,
            "directAddress": true,
        }),
    );

    let prompt = host.line("Device access approval ");
    let approval: Value =
        serde_json::from_str(&prompt["Device access approval ".len()..]).unwrap();
    let approval_id = approval["id"].as_str().unwrap();
    let req = Uuid::new_v4();
    host.send(&format!("device-access-decide {req} {approval_id} trust"));
    let reply_prefix = format!("Device access reply {req} ");
    let cmd_reply: Value =
        serde_json::from_str(&host.line(&reply_prefix)[reply_prefix.len()..]).unwrap();
    assert_eq!(cmd_reply["ok"], true);

    let reply = read_access_frame(&mut tls_stream);
    assert_eq!(reply["status"], "Authorized");
    assert_eq!(reply["method"], "trusted");
    let permit = reply["launchPermit"].as_str().unwrap().to_owned();
    let host_cert = capture.0.lock().unwrap().take().unwrap();
    (host_cert, permit)
}

fn tls(config: &Arc<ClientConfig>, port: u16) -> StreamOwned<ClientConnection, TcpStream> {
    let connection =
        ClientConnection::new(config.clone(), "localhost".try_into().unwrap()).unwrap();
    StreamOwned::new(connection, socket(port))
}

fn post_companion(
    config: &Arc<ClientConfig>,
    port: u16,
    path: &str,
    json: Value,
    status: u16,
) -> Value {
    let data = json.to_string();
    let wire = format!(
        "POST {path} HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\n\r\n{data}",
        data.len()
    );
    let result = request(tls(config, port), &wire).unwrap();
    assert!(
        result.starts_with(&format!("HTTP/1.1 {status} ")),
        "{result}"
    );
    serde_json::from_str(body(&result)).unwrap()
}

#[test]
fn headless_discovery_device_access_applist_and_session_admission() {
    let root = tempfile::tempdir().unwrap();
    let mut host = Host::start(root.path(), false);
    let port = host.port;
    let discovery_path = format!("/serverinfo?uniqueid={CLIENT_ID}");
    let info = get(socket(port), &discovery_path).unwrap();
    assert_game_status(&info, 200);
    assert_eq!(field(body(&info), "uniqueid"), host.id.to_string());
    assert_eq!(
        host.diagnostics("")["listeners"],
        json!({"http":port,"https":port-5,"companion":port+22,"fileTransfer":null,"tunnelCompanion":null})
    );
    assert_eq!(field(body(&info), "hostname"), "Headless protocol fixture");
    assert_eq!(field(body(&info), "HttpsPort"), (port - 5).to_string());
    assert_eq!(field(body(&info), "PairStatus"), "0");
    assert_eq!(field(body(&info), "PiuLinkDeviceAccess"), "1");
    assert_game_status(&get(socket(port), "/applist").unwrap(), 403);
    let unauthenticated_pair = get(
        socket(port),
        &format!("/pair?uniqueid={CLIENT_ID}&phrase=getservercert"),
    )
    .unwrap();
    assert_game_status(&unauthenticated_pair, 403);
    assert_eq!(field(body(&unauthenticated_pair), "paired"), "0");
    assert_eq!(host.devices("devices"), json!([]));

    let client = Client::create(root.path(), "Headless fixture");
    let (host_cert, permit) = enroll_device_access(&mut host, root.path(), &client);
    let config = client.configuration(host_cert.clone());
    let paired = get(
        tls(&config, port - 5),
        &format!("/pair?uniqueid={CLIENT_ID}&phrase=pairchallenge"),
    )
    .unwrap();
    assert_game_status(&paired, 200);
    assert_eq!(field(body(&paired), "paired"), "1");
    let apps = get(tls(&config, port - 5), "/applist").unwrap();
    assert_game_status(&apps, 200);
    assert_eq!(field(body(&apps), "AppTitle"), "Desktop");
    let info = get(tls(&config, port - 5), &discovery_path).unwrap();
    assert_eq!(field(body(&info), "PairStatus"), "1");

    let stranger = Client::create(root.path(), "Unpaired fixture").configuration(host_cert);
    assert!(get(tls(&stranger, port - 5), "/applist").is_err());
    let lease = Uuid::new_v4();
    let companion = port + 22;
    let response = post_companion(
        &config,
        companion,
        "/v1/displays/select",
        json!({"requestId":lease.to_string(),"deviceId":"macos:7","exclusive":false,"accessPermit":permit}),
        200,
    );
    assert_eq!(
        response,
        json!({"status":"ready","requestId":lease.to_string()})
    );
    let list = post_companion(
        &config,
        companion,
        "/v1/displays/session",
        json!({"sessionId":lease.to_string(),"action":"list"}),
        403,
    );
    assert_eq!(list, json!({"error":"session_required"}));
    let invalid_launch = get(
        tls(&config, port - 5),
        &format!("/launch?appid=1&piulinkprepared={}", Uuid::new_v4()),
    )
    .unwrap();
    assert_game_status(&invalid_launch, 403);
    assert_eq!(field(body(&invalid_launch), "gamesession"), "0");
    let stale = post_companion(
        &config,
        companion,
        "/v1/displays/lease",
        json!({"requestId":Uuid::new_v4().to_string(),"action":"abort"}),
        409,
    );
    assert_eq!(stale, json!({"status":"conflict"}));
    let aborted = post_companion(
        &config,
        companion,
        "/v1/displays/lease",
        json!({"requestId":lease.to_string(),"action":"abort"}),
        200,
    );
    assert_eq!(aborted, json!({"status":"accepted"}));
    // Repeating a successful abort stays idempotent.
    let repeated = post_companion(
        &config,
        companion,
        "/v1/displays/lease",
        json!({"requestId":lease.to_string(),"action":"abort"}),
        200,
    );
    assert_eq!(repeated, json!({"status":"accepted"}));

    let devices = host.devices("devices");
    assert_eq!(devices.as_array().unwrap().len(), 1);
    assert_eq!(devices[0]["enabled"], true);
    let device = devices[0]["id"].as_str().unwrap();
    assert_eq!(host.devices(&format!("unpair {device}")), json!([]));
    assert!(get(tls(&config, port - 5), "/applist").is_err());
    assert_game_status(&get(socket(port), &discovery_path).unwrap(), 200);
}

#[test]
fn diagnostics_report_the_bound_host_identity_and_optional_listener() {
    let root = tempfile::tempdir().unwrap();
    let mut host = Host::start(root.path(), true);
    assert_eq!(
        host.diagnostics("unexpected"),
        json!({"ok":false,"error":"invalid_request"})
    );
    let status = host.diagnostics("");
    assert_eq!(status["ok"], true);
    assert_eq!(status["hostId"], host.id.to_string());
    assert_eq!(status["listeners"]["fileTransfer"], host.port + 23);
    assert_eq!(
        socket(host.port + 23).peer_addr().unwrap().port(),
        host.port + 23
    );
    let info = get(socket(host.port), "/serverinfo").unwrap();
    assert_eq!(field(body(&info), "uniqueid"), host.id.to_string());
    let features = &status["features"];
    assert_eq!(features["deviceAccess"], true, "deviceAccess");
    for feature in [
        "discovery",
        "clipboard",
        "microphone",
        "virtualDisplays",
        "hevc",
    ] {
        assert_eq!(features[feature], false, "{feature}");
    }
    assert!(features["gamepad"].is_boolean());
    assert!(features["inputAllowed"].is_boolean());
}
