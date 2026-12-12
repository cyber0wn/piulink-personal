use super::*;
use rustls::pki_types::ServerName;
use std::{fs, net::Ipv6Addr, path::Path, process::Command};

pub(crate) fn certificate(openssl: &Path, directory: &Path, name: &str, host: bool) {
    let usage = if host { "serverAuth" } else { "clientAuth" };
    let output = Command::new(openssl)
        .current_dir(directory)
        .args([
            "req",
            "-new",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-days",
            "1",
            "-config",
            "openssl.cnf",
            "-subj",
            &format!("/CN={name}"),
            "-addext",
            &format!("extendedKeyUsage={usage}"),
            "-addext",
            "subjectAltName=IP:127.0.0.1,IP:::1",
            "-keyout",
            &format!("{name}-key.pem"),
            "-out",
            &format!("{name}.pem"),
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn client_config(path: &Path, name: &str) -> Arc<rustls::ClientConfig> {
    let mut roots = rustls::RootCertStore::empty();
    roots
        .add(identity::certificate(&fs::read(path.join("host.pem")).unwrap()).unwrap())
        .unwrap();
    let certificate =
        identity::certificate(&fs::read(path.join(format!("{name}.pem"))).unwrap()).unwrap();
    let key = fs::read(path.join(format!("{name}-key.pem"))).unwrap();
    let key = rustls_pemfile::private_key(&mut &key[..]).unwrap().unwrap();
    Arc::new(
        rustls::ClientConfig::builder()
            .with_root_certificates(roots)
            .with_client_auth_cert(vec![certificate], key)
            .unwrap(),
    )
}

#[test]
#[ignore = "requires OpenSSL with req -x509v1 to generate a legacy paired certificate"]
fn legacy_pinned_client_completes_tls13_with_its_original_certificate() {
    let openssl = std::path::PathBuf::from(env::var_os("PIULINK_TEST_OPENSSL").unwrap());
    let profile = tempfile::tempdir().unwrap();
    let dir = profile.path();
    fs::write(dir.join("openssl.cnf"), "[req]\ndistinguished_name=dn\n[dn]\n").unwrap();
    certificate(&openssl, dir, "host", true);
    let result = Command::new(openssl).current_dir(dir).args([
        "req", "-new", "-x509", "-x509v1", "-newkey", "rsa:2048", "-nodes", "-days", "1",
        "-config", "openssl.cnf", "-subj", "/CN=Legacy", "-keyout", "legacy-key.pem", "-out", "legacy.pem",
    ]).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    let pem = fs::read_to_string(dir.join("legacy.pem")).unwrap();
    let cert = identity::certificate(pem.as_bytes()).unwrap();
    assert_eq!(x509_parser::parse_x509_certificate(&cert).unwrap().1.version().0, 0);
    let host = Identity::open(dir).unwrap();
    host.authorize(&pem).unwrap();

    let key_pem = fs::read(dir.join("legacy-key.pem")).unwrap();
    let key = rustls_pemfile::private_key(&mut &key_pem[..]).unwrap().unwrap();
    let provider = rustls::crypto::ring::default_provider();
    let legacy = rustls::sign::CertifiedKey::new(vec![cert], provider.key_provider.load_private_key(key).unwrap());
    let mut roots = rustls::RootCertStore::empty();
    roots.add(identity::certificate(&host.public_pem).unwrap()).unwrap();
    let cfg = rustls::ClientConfig::builder_with_protocol_versions(&[&rustls::version::TLS13])
        .with_root_certificates(roots)
        .with_client_cert_resolver(Arc::new(rustls::sign::SingleCertAndKey::from(legacy)));
    let mut client = rustls::ClientConnection::new(Arc::new(cfg), ServerName::IpAddress(Ipv4Addr::LOCALHOST.into())).unwrap();
    let mut server = rustls::ServerConnection::new(host.tls().unwrap().0).unwrap();
    for _ in 0..8 {
        let mut bytes = Vec::new();
        client.write_tls(&mut bytes).unwrap();
        server.read_tls(&mut &bytes[..]).unwrap();
        server.process_new_packets().unwrap();
        bytes.clear();
        server.write_tls(&mut bytes).unwrap();
        client.read_tls(&mut &bytes[..]).unwrap();
        client.process_new_packets().unwrap();
        if !client.is_handshaking() && !server.is_handshaking() { return; }
    }
    panic!("legacy TLS 1.3 handshake did not complete");
}

#[test]
#[ignore = "requires OpenSSL to generate disposable Host and client identities"]
fn paired_and_unpaired_https_over_both_families() {
    let openssl = std::path::PathBuf::from(
        env::var_os("PIULINK_TEST_OPENSSL").expect("set PIULINK_TEST_OPENSSL"),
    );
    let profile = tempfile::tempdir().unwrap();
    let path = profile.path();
    fs::write(
        path.join("openssl.cnf"),
        "[req]\ndistinguished_name=dn\n[dn]\n",
    )
    .unwrap();
    for (name, host) in [("host", true), ("paired", false), ("unpaired", false)] {
        certificate(&openssl, path, name, host);
    }
    fs::write(
        path.join("sunshine.conf"),
        "address_family=both\nencoder=software\n",
    )
    .unwrap();
    let identity = Identity::open(path).unwrap();
    identity
        .authorize(&fs::read_to_string(path.join("paired.pem")).unwrap())
        .unwrap();
    let catalog = app_catalog::Catalog::open(path, path.into(), false).unwrap();
    let bind = catalog.configured_bind().unwrap();
    let https = bind.tcp(0).unwrap();
    let http = bind.tcp(0).unwrap();
    // The wire fixture has no service registration and uses ephemeral local ports.
    let sessions = (0..8)
        .find_map(|_| {
            let rtsp = bind.tcp(0).unwrap();
            let base = rtsp.local_addr().unwrap().port() - 21;
            drop(rtsp);
            session::Sessions::new(
                bind,
                base,
                None,
                catalog.fec_percentage,
                catalog.ping_timeout,
                catalog.input,
                diagnostics::Diagnostics::default(),
            )
            .ok()
        })
        .unwrap();
    let host = Host {
        identity,
        catalog,
        sessions,
        name: "Windows dual-stack fixture".into(),
        port: http.local_addr().unwrap().port(),
        connections: AtomicUsize::new(0),
        gate: Some(admin::Gate::default()),
        upnp: Vec::new(),
        discovery: Mutex::new(None),
        advertised_encoder: Mutex::default(),
        owned_vdd: None,
    };
    let paired = client_config(path, "paired");
    let unpaired = client_config(path, "unpaired");
    for ip in [
        std::net::IpAddr::V4(Ipv4Addr::LOCALHOST),
        Ipv6Addr::LOCALHOST.into(),
    ] {
        thread::scope(|scope| {
            let worker = scope.spawn(|| host.serve(http.accept().unwrap().0, false));
            let mut connection =
                TcpStream::connect((ip, http.local_addr().unwrap().port())).unwrap();
            connection
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            connection
                .write_all(b"GET /serverinfo HTTP/1.1\r\nHost: localhost\r\n\r\n")
                .unwrap();
            let mut reply = String::new();
            connection.read_to_string(&mut reply).unwrap();
            worker.join().unwrap().unwrap();
            assert!(reply.contains("<LocalIP>127.0.0.1</LocalIP>"));
            assert!(reply.contains("<PairStatus>0</PairStatus>"));
            assert!(reply.contains("<PiuLinkDeviceAccess>1</PiuLinkDeviceAccess>"));
        });
        for (cfg, trusted) in [(&paired, true), (&unpaired, false)] {
            thread::scope(|scope| {
                let worker = scope.spawn(|| host.serve(https.accept().unwrap().0, true));
                let socket = TcpStream::connect((ip, https.local_addr().unwrap().port())).unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let tls =
                    rustls::ClientConnection::new(cfg.clone(), ServerName::IpAddress(ip.into()))
                        .unwrap();
                let mut connection = StreamOwned::new(tls, socket);
                let mut reply = String::new();
                let result = connection
                    .write_all(b"GET /serverinfo?uniqueid=qa HTTP/1.1\r\nHost: localhost\r\n\r\n")
                    .and_then(|_| connection.read_to_string(&mut reply));
                let served = worker.join().unwrap();
                if trusted {
                    result.unwrap();
                    served.unwrap();
                    assert!(reply.contains("<PairStatus>1</PairStatus>"));
                    assert!(reply.contains("<LocalIP>127.0.0.1</LocalIP>"));
                    assert!(reply.contains(&format!("<uniqueid>{}</uniqueid>", host.identity.id)));
                } else {
                    assert!(result.is_err() && served.is_err());
                    assert!(reply.is_empty());
                }
            });
        }
    }
}
