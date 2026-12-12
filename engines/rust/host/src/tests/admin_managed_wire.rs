use super::*;
use crate::{
    admin_credentials::{self, Account, Vault},
    listener::Bind,
    windows_credentials::SyntheticVault,
};
use rustls::pki_types::ServerName;
use std::{env, fs, net::TcpStream, path::Path};

fn host(directory: &Path, admin_port: u16) -> Host {
    let identity = crate::Identity::open(directory).unwrap();
    let catalog = crate::app_catalog::Catalog::open(directory, directory.into(), false).unwrap();
    let bind = Bind::development("127.0.0.1").unwrap();
    let sessions = (0..8)
        .find_map(|_| {
            let rtsp = bind.tcp(0).unwrap();
            let port = rtsp.local_addr().unwrap().port();
            drop(rtsp);
            crate::session::Sessions::new(
                bind,
                port - 21,
                None,
                catalog.fec_percentage,
                catalog.ping_timeout,
                catalog.input,
                crate::diagnostics::Diagnostics::default(),
            )
            .ok()
        })
        .unwrap();
    Host {
        catalog,
        identity,
        sessions,
        name: "Managed credential test".into(),
        port: admin_port - 1,
        connections: AtomicUsize::new(0),
        gate: Some(Gate::default()),
        upnp: Vec::new(),
        discovery: Mutex::new(None),
        advertised_encoder: Mutex::default(),
        owned_vdd: None,
    }
}

fn request(
    host: &Host,
    listener: &TcpListener,
    credentials: &CredentialMode,
    tokens: &csrf::Tokens,
    authorization: &str,
    method: &str,
    path: &str,
    body: &str,
) -> (u16, Value) {
    let mut trust = rustls::RootCertStore::empty();
    trust
        .add(certificate(&host.identity.public_pem).unwrap())
        .unwrap();
    let tls = rustls::ClientConfig::builder()
        .with_root_certificates(trust)
        .with_no_client_auth();
    let reply = thread::scope(|scope| {
        let worker = scope.spawn(|| {
            let socket = listener.accept().unwrap().0;
            let mut restart = false;
            serve_connection(
                host,
                socket,
                host.identity.admin_tls().unwrap(),
                tokens,
                credentials,
                &mut restart,
            )
            .unwrap();
            assert!(!restart);
        });
        let address = listener.local_addr().unwrap();
        let socket = TcpStream::connect(address).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(4)))
            .unwrap();
        let tls = rustls::ClientConnection::new(
            Arc::new(tls),
            ServerName::IpAddress(address.ip().into()),
        )
        .unwrap();
        let mut stream = StreamOwned::new(tls, socket);
        write!(stream, "{method} {path} HTTP/1.1\r\nHost: localhost\r\nAuthorization: {authorization}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        let mut reply = String::new();
        stream.read_to_string(&mut reply).unwrap();
        worker.join().unwrap();
        reply
    });
    let (headers, body) = reply.split_once("\r\n\r\n").unwrap();
    let status = headers
        .split_ascii_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    (status, serde_json::from_str(body).unwrap())
}

fn basic(username: &str, password: &str) -> String {
    format!(
        "Basic {}",
        Base64::encode_string(format!("{username}:{password}").as_bytes())
    )
}

struct InterruptedWrite<'a>(&'a WindowsVault);

impl Vault for InterruptedWrite<'_> {
    fn read(&self) -> Result<Account> {
        self.0.read()
    }
    fn write(&self, _: &str, _: &str) -> Result<()> {
        anyhow::bail!("Fixture stopped before switching vault credential")
    }
}

#[test]
#[ignore = "requires OpenSSL and a Windows user logon vault for the disposable credential"]
fn managed_credential_https_recovers_both_sides_of_the_vault_commit() {
    let openssl = env::var_os("PIULINK_TEST_OPENSSL").expect("set PIULINK_TEST_OPENSSL");
    let fixture = tempfile::tempdir().unwrap();
    let directory = fixture.path();
    fs::write(
        directory.join("openssl.cnf"),
        "[req]\ndistinguished_name=dn\n[dn]\n",
    )
    .unwrap();
    for (name, host) in [("host", true), ("paired", false)] {
        crate::dual_stack_wire::certificate(Path::new(&openssl), directory, name, host);
    }
    let pem = fs::read_to_string(directory.join("paired.pem")).unwrap();
    let paired = certificate(pem.as_bytes()).unwrap();
    let path = directory.join("state.json");
    let initial = {
        let identity = crate::Identity::open(directory).unwrap();
        identity.authorize_named(&pem, "Kept device").unwrap();
        let mut state = identity.state().unwrap();
        admin_password::apply(
            &mut state,
            &admin_password::verifier("old", "previous:secret", "old-salt"),
        );
        fs::write(&path, serde_json::to_vec(&state).unwrap()).unwrap();
        state
    };

    let synthetic = SyntheticVault::new();
    let vault = &synthetic.vault;
    let old = basic("old", "previous:secret");
    let rotated = basic("next", "fresh:锁🔐");
    vault.write("old", "previous:secret").unwrap();
    let mode = CredentialMode::Managed {
        vault: vault.clone(),
        installed: true,
    };
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let save = |state: &Value| -> Result<()> {
        fs::write(&path, serde_json::to_vec(state)?)?;
        Ok(())
    };
    let candidate = admin_password::verifier("next", "fresh:锁🔐", "new-salt");
    assert!(admin_credentials::rotate(
        initial.clone(),
        &candidate,
        "next",
        "fresh:锁🔐",
        &InterruptedWrite(vault),
        save
    )
    .is_err());
    {
        let host = host(directory, port);
        let tokens = csrf::Tokens::default();
        assert_eq!(
            request(
                &host,
                &listener,
                &mode,
                &tokens,
                &old,
                "GET",
                "/api/clients/list",
                ""
            )
            .0,
            200
        );
        assert_eq!(
            request(
                &host,
                &listener,
                &mode,
                &tokens,
                &rotated,
                "GET",
                "/api/clients/list",
                ""
            )
            .0,
            401
        );
        assert_eq!(host.identity.state().unwrap(), initial);
    }

    let mut pending_saved = false;
    admin_credentials::rotate(
        initial.clone(),
        &candidate,
        "next",
        "fresh:锁🔐",
        vault,
        |state| {
            ensure!(!pending_saved, "Fixture stopped before finalizing profile");
            pending_saved = true;
            save(state)
        },
    )
    .unwrap();
    assert_eq!(&*vault.read().unwrap().password, "fresh:锁🔐");
    {
        let host = host(directory, port);
        let tokens = csrf::Tokens::default();
        assert_eq!(
            request(
                &host,
                &listener,
                &mode,
                &tokens,
                &old,
                "GET",
                "/api/clients/list",
                ""
            )
            .0,
            401
        );
        assert_eq!(
            request(
                &host,
                &listener,
                &mode,
                &tokens,
                &rotated,
                "GET",
                "/api/clients/list",
                ""
            )
            .0,
            200
        );
        assert!(host.identity.authorized(paired.as_ref()).unwrap());
        assert_eq!(host.identity.state().unwrap()["root"], initial["root"]);
        let body = json!({"currentUsername":"next","currentPassword":"fresh:锁🔐","newPassword":"final","confirmNewPassword":"final"});
        assert_eq!(
            request(
                &host,
                &listener,
                &mode,
                &tokens,
                &rotated,
                "POST",
                "/api/password",
                &body.to_string()
            ),
            (200, json!({"status":true}))
        );
        assert_eq!(&*vault.read().unwrap().password, "final");
        assert_eq!(
            request(
                &host,
                &listener,
                &mode,
                &tokens,
                &rotated,
                "GET",
                "/api/clients/list",
                ""
            )
            .0,
            401
        );
    }
    let host = host(directory, port);
    assert_eq!(
        request(
            &host,
            &listener,
            &mode,
            &csrf::Tokens::default(),
            &basic("next", "final"),
            "GET",
            "/api/clients/list",
            ""
        )
        .0,
        200
    );
    assert!(host.identity.authorized(paired.as_ref()).unwrap());
    assert_eq!(host.identity.state().unwrap()["root"], initial["root"]);
    synthetic.clear().unwrap();
    assert!(vault.read().is_err());
}
