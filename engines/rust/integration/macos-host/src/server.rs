use crate::{
    applications::{Application, Catalog},
    clipboard,
    codec_support::CodecSupport,
    device_access::{
        read_frame, write_frame, Approval, Authority, ChallengeResponse, Channel, ChannelRoute,
        Decision, Outcome, Proof, Reply, INVITATION_LIFETIME,
    },
    display_modes::{self, DisplayKind},
    displays::{self, Inventory, SessionAction},
    enrollment_transport::{self, AUTHENTICATE, DISCOVER, TLS_HANDSHAKE},
    Query,
    identity::{self, Identity},
    input::Input,
    listener::HostAddress,
    microphone, network, paired_clients,
    session::{DisplaySwitchError, LaunchApplication, Preparation, SessionDisplay, Sessions},
    transfer::{self, Receiver, SendEndpoint, SendTarget, TransferIdentity},
    virtual_displays::VirtualDisplays,
};
use anyhow::{bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use fs2::FileExt;
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    env,
    ffi::{c_char, c_void, CString},
    fs,
    io::{self, BufRead, Read, Write},
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    ptr,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc, Arc, Mutex, MutexGuard,
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;
use zeroize::Zeroizing;

#[path = "transfer_peers.rs"]
mod transfer_peers;
use transfer_peers::{PairRequest, TransferPeers};

const HELP: &str =
    "Usage: PiuLinkHost --profile DIR --capture HELPER [--bind IP] [--port PORT] [--managed-ports] [--name NAME] [--display-id ID] [--clipboard true|false] [--session-guardian-default true|false] [--file-inbox DIR] [--microphone-device UID] [--microphone-default-input true|false] [--virtual-displays true|false] [--headless-capture]";
const GUARDIAN_POLL: Duration = Duration::from_millis(250);
const DESKTOP_ART: &[u8] = include_bytes!("../../../host/assets/desktop.png");
const MAX_CLIENTS: usize = 48;
const MAX_ACCESS_CLIENTS: usize = 8;
const APPROVAL_TIMEOUT: Duration = Duration::from_secs(25);
const REQUEST_LIMIT: usize = 24 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(8);
const COMPANION_OFFSET: u16 = 22;
const DEFAULT_GAMESTREAM_PORT: u16 = 48989;
const LEGACY_GAMESTREAM_PORT: u16 = 47989;
const COMPANION_PORT: u16 = 48011;
const TRANSFER_OFFSET: u16 = 23;
const RTSP_OFFSET: u16 = 21;
const MAX_FILE_SENDS: usize = 4;
const MAX_FILE_TUNNELS: usize = 4;
const PRIVATE_COMPANION_PORT: u16 = 48013;
const COMPANION_HEADER_LIMIT: usize = 8192;
const COMPANION_BODY_LIMIT: usize = 4096;
const INPUT_STATUS_PATH: &str = "/v1/displays/input-status";
const INPUT_STATUS_BODY_LIMIT: usize = 512;
const MICROPHONE_PATH: &str = "/v1/microphone";
const MICROPHONE_UPGRADE: &str = "piulink-microphone-v1";
const MICROPHONE_POLL: Duration = Duration::from_millis(200);
const MICROPHONE_USE_TTL: Duration = Duration::from_secs(1);
const DISPLAY_LEASE_LIFETIME: Duration = Duration::from_secs(45);
const BULK_UNPAIR_MARKER: &str = "unpair-all.pending";
const BULK_UNPAIR_PENDING: &str = "bulk_revocation_pending";
static INPUT_ACCESS_PROMPT: AtomicBool = AtomicBool::new(false);

#[derive(Debug)]
pub(crate) enum RequiredListener {
    GameStreamHttp,
    GameStreamTls,
    Companion,
}

impl RequiredListener {
    // Keep these startup statuses in sync with MacHostRuntime.DescribeExit.
    pub(crate) fn occupied_status(&self) -> u8 {
        match self {
            Self::GameStreamHttp => 80,
            Self::GameStreamTls => 81,
            Self::Companion => 82,
        }
    }

    fn listen(self, bind: HostAddress, port: u16) -> Result<TcpListener> {
        let address = bind.with_port(port);
        network::listen(address, 128)
            .with_context(|| format!("binding {address}"))
            .context(self)
    }
}

impl std::fmt::Display for RequiredListener {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::GameStreamHttp => "GameStream HTTP",
            Self::GameStreamTls => "GameStream TLS",
            Self::Companion => "Host Companion TLS",
        })
    }
}

struct Options {
    profile: PathBuf,
    capture: PathBuf,
    bind: HostAddress,
    port: u16,
    companion_port: u16,
    file_port: Option<u16>,
    name: String,
    display: Option<u32>,
    clipboard: bool,
    session_guardian_default: bool,
    file_inbox: Option<PathBuf>,
    microphone_device: Option<String>,
    microphone_default_input: bool,
    virtual_displays: bool,
    headless_capture: bool,
}

impl Options {
    fn parse(args: impl IntoIterator<Item = String>) -> Result<Self> {
        let mut args = args.into_iter();
        let mut profile = None;
        let mut capture = None;
        let mut bind = None;
        let mut explicit_port = None;
        let mut managed_ports = false;
        let mut name = String::from("PiuLink Mac");
        let mut display = None;
        let mut clipboard = false;
        let mut session_guardian_default = false;
        let mut file_inbox = None;
        let mut microphone_device = None;
        let mut microphone_default_input = false;
        let mut virtual_displays = false;
        let mut headless_capture = false;
        while let Some(flag) = args.next() {
            match flag.as_str() {
                "--headless-capture" => {
                    headless_capture = true;
                    continue;
                }
                "--managed-ports" => {
                    managed_ports = true;
                    continue;
                }
                _ => {}
            }
            let value = args
                .next()
                .with_context(|| format!("missing value for {flag}"))?;
            match flag.as_str() {
                "--profile" => profile = Some(PathBuf::from(value)),
                "--capture" => capture = Some(PathBuf::from(value)),
                "--bind" => bind = Some(value.parse().context("Invalid Host bind address")?),
                "--port" => explicit_port = Some(value.parse()?),
                "--name" => name = value,
                "--microphone-device" => microphone_device = Some(value),
                "--microphone-default-input" => microphone_default_input = value.parse()?,
                "--virtual-displays" => {
                    virtual_displays = value
                        .parse()
                        .context("Virtual displays must be true or false")?
                }
                "--file-inbox" => {
                    let inbox = PathBuf::from(value);
                    ensure!(inbox.is_absolute(), "File inbox must be an absolute path");
                    file_inbox = Some(inbox);
                }
                "--clipboard" => {
                    clipboard = value.parse().context("Clipboard must be true or false")?
                }
                "--session-guardian-default" => {
                    session_guardian_default =
                        value.parse().context("Session guardian must be true or false")?
                }
                "--display-id" => {
                    let id = value.parse::<u32>().context("Invalid display ID")?;
                    ensure!(id != 0, "Invalid display ID");
                    display = Some(id);
                }
                _ => bail!("unknown option {flag}\n{HELP}"),
            }
        }
        let profile = profile.context(HELP)?;
        // Explicit standalone ports retain the offsets used by development and loopback clients.
        managed_ports |= explicit_port.is_none();
        let port = explicit_port.unwrap_or_else(|| configured_port(&profile));
        let (companion_port, file_port) = if managed_ports {
            ensure!(
                valid_managed_port(port),
                "invalid or overlapping managed base port"
            );
            (COMPANION_PORT, file_inbox.as_ref().map(|_| transfer::PORT))
        } else {
            let offset = if file_inbox.is_some() {
                TRANSFER_OFFSET
            } else {
                COMPANION_OFFSET
            };
            ensure!((6..=u16::MAX - offset).contains(&port), "invalid base port");
            (
                port + COMPANION_OFFSET,
                file_inbox.as_ref().map(|_| port + TRANSFER_OFFSET),
            )
        };
        ensure!(
            !name.is_empty() && name.len() <= 63 && !name.chars().any(char::is_control),
            "invalid host name"
        );
        let capture = capture
            .context(HELP)?
            .canonicalize()
            .context("capture helper not found")?;
        ensure!(capture.is_file(), "capture helper is not a regular file");
        ensure!(
            !microphone_default_input || microphone_device.as_deref() == Some(microphone::SUPPORTED_UID),
            "Default input routing requires the supported selected virtual microphone"
        );
        if headless_capture {
            ensure!(
                bind.is_some_and(|address: HostAddress| {
                    address == network::loopback_v4()
                        || address.with_port(0)
                            == SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, 0))
                }) && !managed_ports
                    && ![DEFAULT_GAMESTREAM_PORT, LEGACY_GAMESTREAM_PORT].contains(&port),
                "Headless capture requires --bind 127.0.0.1 or ::1 and a nondefault Host port"
            );
            ensure!(
                display.is_none_or(|id| id == crate::session::HEADLESS_DISPLAY)
                    && !clipboard
                    && file_inbox.is_none()
                    && microphone_device.is_none(),
                "Headless capture requires the fixture display and disabled desktop integrations"
            );
            ensure_private_fixture_profile(&profile)?;
        }
        Ok(Self {
            profile,
            capture,
            bind: bind.unwrap_or_else(network::loopback_v4),
            port,
            companion_port,
            file_port,
            name,
            display,
            clipboard,
            session_guardian_default,
            file_inbox,
            microphone_device,
            microphone_default_input,
            virtual_displays,
            headless_capture,
        })
    }
}

fn valid_managed_port(port: u16) -> bool {
    (1024..=u16::MAX - RTSP_OFFSET).contains(&port)
        && [port, port - 5, port + RTSP_OFFSET]
            .into_iter()
            .all(|listener| !(COMPANION_PORT..=PRIVATE_COMPANION_PORT).contains(&listener))
}

fn configured_port(profile: &Path) -> u16 {
    fs::read_to_string(profile.join("sunshine.conf"))
        .ok()
        .and_then(|config| parse_configured_port(&config))
        .unwrap_or(DEFAULT_GAMESTREAM_PORT)
}

fn parse_configured_port(config: &str) -> Option<u16> {
    config
        .trim_start_matches('\u{feff}')
        .lines()
        .find_map(|line| {
            let (key, value) = line.split_once('=')?;
            key.trim()
                .eq_ignore_ascii_case("port")
                .then(|| value.trim())
                .filter(|value| value.bytes().all(|byte| byte.is_ascii_digit()))?
                .parse()
                .ok()
                .filter(|port| valid_managed_port(*port))
        })
}

fn ensure_private_fixture_profile(profile: &Path) -> Result<()> {
    let parent = profile
        .parent()
        .context("Missing temporary fixture directory")?
        .canonicalize()?;
    let temp = env::temp_dir().canonicalize()?;
    let metadata = fs::symlink_metadata(&parent)?;
    ensure!(
        profile.is_absolute()
            && profile.file_name().is_some()
            && parent != temp
            && parent.starts_with(&temp)
            && metadata.is_dir()
            && metadata.permissions().mode() & 0o077 == 0
            && metadata.uid() == unsafe { libc::geteuid() },
        "Headless capture requires a profile in a private temporary directory"
    );
    ensure!(
        matches!(fs::symlink_metadata(profile), Err(error) if error.kind() == io::ErrorKind::NotFound),
        "Headless capture requires a fresh fixture profile"
    );
    Ok(())
}

pub(crate) fn run() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    if args == ["--help"] {
        println!("{HELP}");
        return Ok(());
    }
    if args == ["--version"] {
        println!("PiuLinkHost {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    if args == ["--input-access"] || args == ["--input-access-request"] {
        let allowed = if args == ["--input-access-request"] {
            crate::input::Input::request_access()
        } else {
            crate::input::Input::has_access()
        };
        println!("{allowed}");
        return Ok(());
    }
    if args == ["--gamepad-status"] {
        println!(
            "{}",
            json!({"authorized": crate::gamepad_native::authorized()})
        );
        return Ok(());
    }
    let options = Options::parse(args)?;
    if options.headless_capture {
        ensure!(
            Inventory::read(&options.capture)?.is_fixture(crate::session::HEADLESS_DISPLAY),
            "Headless capture requires the matching generated display helper"
        );
    }
    let http = RequiredListener::GameStreamHttp.listen(options.bind, options.port)?;
    let https = RequiredListener::GameStreamTls.listen(options.bind, options.port - 5)?;
    let companion = RequiredListener::Companion.listen(options.bind, options.companion_port)?;
    for listener in [&http, &https, &companion] {
        listener.set_nonblocking(true)?;
    }
    let identity = prepare_profile(&options.profile)?;
    let authority = Authority::open(
        &options.profile,
        &enrollment_transport::host_spki(&identity)?,
    )?;
    recover_bulk_unpair(&options.profile, &identity, &authority)
        .context("Resume interrupted device revocation")?;
    let codecs = probe_codecs(&options.capture);
    let clipboard = options
        .clipboard
        .then(|| clipboard::helper(&options.capture))
        .flatten();
    let microphone_helper = options.capture.with_file_name("PiuLinkMicrophone");
    let route_journal = options.profile.canonicalize()?.join(microphone::ROUTE_JOURNAL);
    if !options.headless_capture
        && route_journal.exists()
        && microphone::recover_default_input(&microphone_helper, &route_journal).is_err()
    {
        eprintln!("Default microphone restoration is pending.");
    }
    let microphone = options
        .microphone_device
        .as_deref()
        .and_then(|uid| match microphone::device(&microphone_helper, uid) {
            Ok(Some(name)) => Some(RemoteMicrophone {
                helper: microphone_helper,
                uid: uid.to_owned(),
                name,
                default_input_route: options.microphone_default_input.then_some(route_journal),
                claimed: AtomicBool::new(false),
                active: AtomicBool::new(false),
                use_probe: Mutex::new(None),
            }),
            _ => {
                eprintln!("Remote microphone device is unavailable.");
                None
            }
        });
    let files =
        options.file_inbox.zip(options.file_port).and_then(
            |(inbox, port)| match FileTransfers::open(&options.profile, port, inbox) {
                Ok(files) => Some(files),
                Err(_) => {
                    eprintln!("File transfer registry or identity is unavailable.");
                    None
                }
            },
        );
    let virtual_displays = Arc::new(Mutex::new(VirtualDisplays::new(
        &options.capture,
        options.virtual_displays,
    )));
    let guardian_path = options.profile.join("session-guardian.json");
    let guardian_enabled = match fs::read(&guardian_path) {
        Ok(value) => serde_json::from_slice(&value).unwrap_or(false),
        Err(error) if error.kind() == io::ErrorKind::NotFound => options.session_guardian_default,
        Err(_) => false,
    };
    let host = Arc::new(Host {
        enrollment_tls: enrollment_transport::tls(&identity)?,
        identity,
        catalog: Catalog::new(&options.profile),
        authority,
        access: Mutex::new(AccessState::default()),
        sessions: (if options.headless_capture {
            Sessions::headless(options.capture, options.port, codecs)
        } else {
            Sessions::new(options.capture, options.port, codecs, options.display)
        })
        .with_virtual_displays(virtual_displays.clone()),
        guardian_path,
        clipboard,
        microphone,
        virtual_displays,
        files,
        name: options.name,
        bind: options.bind,
        port: options.port,
        companion_port: options.companion_port,
        connections: AtomicUsize::new(0),
        access_connections: AtomicUsize::new(0),
        local_display_switch: AtomicBool::new(false),
        revocation_pending: AtomicBool::new(false),
        stopped: AtomicBool::new(false),
    });
    host.sessions.set_guardian(guardian_enabled);
    let receiver = host
        .files
        .as_ref()
        .and_then(|files| match host.start_file_receiver(files) {
            Ok(receiver) => {
                files.ready.store(true, Ordering::Release);
                Some(receiver)
            }
            Err(_) => {
                eprintln!("File transfer listener is unavailable.");
                None
            }
        });
    let discovery = advertise(options.bind, &host.name, host.port);
    let diagnostics = DiagnosticsReadiness {
        host_id: Uuid::parse_str(&host.identity.id)
            .ok()
            .filter(|id| !id.is_nil()),
        http: http.local_addr()?.port(),
        https: https.local_addr()?.port(),
        companion: companion.local_addr()?.port(),
        file_transfer: receiver
            .as_ref()
            .map(|receiver| receiver.local_addr().port()),
        discovery: discovery.is_some(),
    };
    if let Some(id) = diagnostics.host_id {
        println!("Host identity {id}");
    }
    println!("Host ready: {}", options.bind.with_port(options.port));
    let command_host = host.clone();
    thread::spawn(move || command_host.commands(diagnostics));
    let mut next_guardian_poll = Instant::now();
    while !host.stopped.load(Ordering::Acquire) {
        for (listener, protocol) in [
            (&http, Protocol::Http),
            (&https, Protocol::GameStreamTls),
            (&companion, Protocol::Companion),
        ] {
            match listener.accept() {
                Ok((stream, _)) => host.accept(stream, protocol),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => (),
                Err(error) => return Err(error.into()),
            }
        }
        host.accept_tunnel()?;
        host.reap_file_tunnels();
        let now = Instant::now();
        if now >= next_guardian_poll {
            if let Some(id) = host.sessions.poll_guardian(now) {
                println!("Session guardian released {id}");
            }
            next_guardian_poll = now + GUARDIAN_POLL;
        }
        thread::sleep(Duration::from_millis(10));
    }
    host.sessions.shutdown();
    let file_tunnels = {
        let mut access = host.access.lock().unwrap();
        access.stop_file_tunnels();
        std::mem::take(&mut access.file_tunnels)
    };
    drop(file_tunnels);
    host.virtual_displays.lock().unwrap().clear();
    Ok(())
}

fn probe_codecs(capture: &Path) -> CodecSupport {
    let Ok(mut child) = Command::new(capture)
        .arg("--encoder-capabilities")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return CodecSupport::AVC_ONLY;
    };
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => {
                return child
                    .wait_with_output()
                    .map_or(CodecSupport::AVC_ONLY, |output| {
                        codec_support(&output.stdout)
                    });
            }
            Ok(None) => thread::sleep(Duration::from_millis(10)),
            _ => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    CodecSupport::AVC_ONLY
}

fn codec_support(output: &[u8]) -> CodecSupport {
    let supports = |name: &[u8]| {
        output
            .split(u8::is_ascii_whitespace)
            .any(|value| value == name)
    };
    if !supports(b"h264") {
        return CodecSupport::AVC_ONLY;
    }
    let hevc = supports(b"hevc");
    CodecSupport {
        hevc: if !hevc {
            1
        } else if supports(b"hevc-main10") {
            3
        } else {
            2
        },
        av1: if supports(b"av1") { 2 } else { 1 },
        yuv444: [false, hevc && supports(b"hevc-444"), false],
        yuv444_10: [false, hevc && supports(b"hevc-444-main10"), false],
        ..CodecSupport::AVC_ONLY
    }
}

fn non_empty_file(path: &Path) -> Result<bool> {
    match fs::metadata(path) {
        Ok(meta) => Ok(meta.is_file() && meta.len() > 0),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn prepare_profile(directory: &Path) -> Result<Identity> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(directory)?;
    let meta = fs::symlink_metadata(directory)?;
    ensure!(
        meta.is_dir() && meta.permissions().mode() & 0o077 == 0,
        "Host profile must be a private directory (mode 0700)"
    );
    let init = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(directory.join("initialize.lock"))?;
    init.try_lock_exclusive()
        .context("Host profile initialization in progress")?;
    let cert = directory.join("host.pem");
    let key = directory.join("host-key.pem");
    let state_exists = directory.join("state.json").try_exists()?;
    let cert_ready = non_empty_file(&cert)?;
    let key_ready = non_empty_file(&key)?;
    if !cert_ready || !key_ready {
        if state_exists {
            bail!("Host certificate and private key must both exist");
        }
        for path in [&cert, &key] {
            match fs::remove_file(path) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        let staging = tempfile::tempdir_in(directory)?;
        let new_cert = staging.path().join("host.pem");
        let new_key = staging.path().join("host-key.pem");
        let config = staging.path().join("certificate.cnf");
        fs::write(
            &config,
            "[req]\ndistinguished_name = name\nx509_extensions = host\n[name]\n[host]\nbasicConstraints = critical,CA:FALSE\nkeyUsage = critical,digitalSignature,keyEncipherment\nextendedKeyUsage = serverAuth\n",
        )?;
        let status = Command::new("/usr/bin/openssl")
            .args([
                "req",
                "-new",
                "-x509",
                "-newkey",
                "rsa:2048",
                "-sha256",
                "-nodes",
                "-days",
                "3650",
                "-subj",
                "/CN=PiuLink Host",
                "-config",
            ])
            .arg(config)
            .arg("-keyout")
            .arg(&new_key)
            .arg("-out")
            .arg(&new_cert)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?;
        ensure!(status.success(), "could not create the Host TLS identity");
        fs::set_permissions(&new_key, fs::Permissions::from_mode(0o600))?;
        fs::rename(&new_key, &key)?;
        if let Err(error) = fs::rename(&new_cert, &cert) {
            let _ = fs::remove_file(&key);
            return Err(error.into());
        }
    }
    Identity::open(directory)
}

type ServiceRef = *mut c_void;

unsafe extern "C" {
    fn DNSServiceRegister(
        service: *mut ServiceRef,
        flags: u32,
        interface: u32,
        name: *const c_char,
        service_type: *const c_char,
        domain: *const c_char,
        host: *const c_char,
        port: u16,
        txt_length: u16,
        txt: *const c_void,
        callback: Option<
            unsafe extern "C" fn(
                ServiceRef,
                u32,
                i32,
                *const c_char,
                *const c_char,
                *const c_char,
                *mut c_void,
            ),
        >,
        context: *mut c_void,
    ) -> i32;
    fn DNSServiceRefDeallocate(service: ServiceRef);
}

struct Advertisement(ServiceRef);

impl Drop for Advertisement {
    fn drop(&mut self) {
        unsafe { DNSServiceRefDeallocate(self.0) }
    }
}

fn advertise(bind: HostAddress, name: &str, port: u16) -> Option<Advertisement> {
    // Bonjour advertises on all interfaces. A specific address offers manual
    // connections so discovery cannot advertise a listener on the wrong interface.
    if !bind.ip().is_unspecified() {
        return None;
    }
    let mut service = ptr::null_mut();
    let name = CString::new(name).ok()?;
    // No callback is required and the registration belongs to our foreground
    // process, so stopping the Host also closes the mDNS registration.
    let result = unsafe {
        DNSServiceRegister(
            &mut service,
            0,
            0,
            name.as_ptr(),
            c"_nvstream._tcp".as_ptr(),
            c"local.".as_ptr(),
            ptr::null(),
            port.to_be(),
            0,
            ptr::null(),
            None,
            ptr::null_mut(),
        )
    };
    if result != 0 {
        eprintln!("Unable to register local discovery ({result}).");
        return None;
    }
    (!service.is_null()).then_some(Advertisement(service))
}

struct Host {
    identity: Identity,
    catalog: Catalog,
    enrollment_tls: Arc<ServerConfig>,
    authority: Authority,
    access: Mutex<AccessState>,
    sessions: Sessions,
    guardian_path: PathBuf,
    clipboard: Option<PathBuf>,
    microphone: Option<RemoteMicrophone>,
    virtual_displays: Arc<Mutex<VirtualDisplays>>,
    files: Option<FileTransfers>,
    name: String,
    bind: HostAddress,
    port: u16,
    companion_port: u16,
    connections: AtomicUsize,
    access_connections: AtomicUsize,
    local_display_switch: AtomicBool,
    revocation_pending: AtomicBool,
    stopped: AtomicBool,
}

fn recover_bulk_unpair(profile: &Path, identity: &Identity, authority: &Authority) -> Result<()> {
    let metadata = match fs::symlink_metadata(profile.join(BULK_UNPAIR_MARKER)) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    ensure!(
        metadata.is_file() && metadata.len() == 0 && metadata.mode() & 0o077 == 0,
        "Invalid device revocation marker"
    );
    finish_bulk_unpair(profile, identity, authority, None)
}

fn finish_bulk_unpair(
    profile: &Path,
    identity: &Identity,
    authority: &Authority,
    live_peers: Option<&TransferPeers>,
) -> Result<()> {
    authority.revoke_all()?;
    if let Some(peers) = live_peers {
        peers.remove_all()?;
    } else {
        TransferPeers::open(profile)?.remove_all()?;
    }
    identity.change_clients(paired_clients::Change::Clear)?;

    // Keep the intent file until every state-file rename is durable.
    let directory = fs::File::open(profile)?;
    directory.sync_all()?;
    fs::remove_file(profile.join(BULK_UNPAIR_MARKER))?;
    directory.sync_all()?;
    Ok(())
}

struct DiagnosticsReadiness {
    host_id: Option<Uuid>,
    http: u16,
    https: u16,
    companion: u16,
    file_transfer: Option<u16>,
    // The DNS-SD registration handle lives on the listener thread for this
    // process lifetime. This value records registration acceptance only.
    discovery: bool,
}

struct RemoteMicrophone {
    helper: PathBuf,
    uid: String,
    name: String,
    default_input_route: Option<PathBuf>,
    claimed: AtomicBool,
    active: AtomicBool,
    use_probe: Mutex<Option<(Instant, Option<bool>)>>,
}

impl RemoteMicrophone {
    fn claim(&self) -> Option<MicrophoneConnection<'_>> {
        (!self.claimed.swap(true, Ordering::AcqRel)).then(|| MicrophoneConnection(self))
    }

    fn supported_use(&self) -> Option<bool> {
        let mut cached = self.use_probe.lock().unwrap();
        if let Some((time, active)) = *cached {
            if time.elapsed() < MICROPHONE_USE_TTL {
                return active;
            }
        }
        let active = microphone::in_use(&self.helper, &self.uid).ok();
        *cached = Some((Instant::now(), active));
        active
    }
}

struct MicrophoneConnection<'a>(&'a RemoteMicrophone);

impl Drop for MicrophoneConnection<'_> {
    fn drop(&mut self) {
        self.0.active.store(false, Ordering::Release);
        self.0.claimed.store(false, Ordering::Release);
    }
}

struct FileTransfers {
    identity: TransferIdentity,
    peers: TransferPeers,
    port: u16,
    inbox: PathBuf,
    ready: AtomicBool,
    jobs: Mutex<HashMap<Uuid, Arc<AtomicBool>>>,
}

impl FileTransfers {
    fn open(profile: &Path, port: u16, inbox: PathBuf) -> Result<Self> {
        Ok(Self {
            identity: TransferIdentity::load(profile)?,
            peers: TransferPeers::open(profile)?,
            port,
            inbox,
            ready: AtomicBool::new(false),
            jobs: Mutex::new(HashMap::new()),
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FileSendRequest {
    peer_id: String,
    path: PathBuf,
    #[serde(default)]
    directory: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FileTunnelRequest {
    invite_id: String,
    peer_fingerprint: String,
    route_id: String,
    port: Option<u16>,
}

struct FileTunnel {
    invite: Uuid,
    owner: [u8; 32],
    receiver: Receiver,
    reverse_port: Option<u16>,
    directory_v1: AtomicBool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InputStatusRequest {
    session_id: String,
    action: InputStatusAction,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
enum InputStatusAction {
    TextFocus,
    ViewportPointer,
    ViewportCaret,
    VirtualMicrophoneUse,
}

impl InputStatusRequest {
    fn parse(body: &[u8]) -> Option<(Uuid, InputStatusAction)> {
        let request: Self = serde_json::from_slice(body).ok()?;
        if !valid_command_id(&request.session_id) {
            return None;
        }
        Some((Uuid::parse_str(&request.session_id).ok()?, request.action))
    }
}

impl InputStatusAction {
    fn probe(self, display: u32) -> Option<Value> {
        match self {
            Self::TextFocus => {
                Input::text_focus_at_pointer(display).map(|active| json!({"active": active}))
            }
            Self::ViewportPointer | Self::ViewportCaret => {
                let (pointer, caret) =
                    Input::viewport(display, matches!(self, Self::ViewportCaret))?;
                let position = |(x, y)| json!({"x": x, "y": y});
                Some(json!({"pointer": pointer.map(position), "caret": caret.map(position)}))
            }
            Self::VirtualMicrophoneUse => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Protocol {
    Http,
    GameStreamTls,
    Companion,
    TunnelCompanion,
}

impl Protocol {
    fn is_companion(self) -> bool {
        matches!(self, Self::Companion | Self::TunnelCompanion)
    }
}

#[derive(Default)]
struct AccessState {
    pending_display: Option<DisplayLease>,
    approval: Option<PendingApproval>,
    invitation: Option<ActiveInvitation>,
    tunnel_listener: Option<TcpListener>,
    file_tunnels: HashMap<Uuid, FileTunnel>,
}

struct ActiveInvitation {
    id: Uuid,
    address: Option<Ipv4Addr>,
    expires_at_unix_seconds: u64,
}

struct PendingApproval {
    id: Uuid,
    owner: [u8; 32],
    can_trust: bool,
    sender: Option<mpsc::SyncSender<Decision>>,
}

struct DisplayLease {
    request: Uuid,
    owner: [u8; 32],
    address: HostAddress,
    local: HostAddress,
    route: ChannelRoute,
    display: u32,
    expires: Instant,
}

impl DisplayLease {
    fn same_peer(&self, owner: [u8; 32], remote: HostAddress, local: HostAddress) -> bool {
        self.owner == owner && self.address == remote && self.local == local
    }

    fn matches_channel(&self, channel: Channel) -> bool {
        self.route == channel.route && self.same_peer(channel.owner, channel.remote, channel.local)
    }
}

impl AccessState {
    fn expire(&mut self) {
        self.pending_display
            .take_if(|lease| lease.expires <= Instant::now());
    }

    fn can_prepare(&mut self, request: Uuid, channel: Channel, display: u32) -> bool {
        self.expire();
        self.pending_display.as_ref().is_none_or(|lease| {
            lease.request == request && lease.display == display && lease.matches_channel(channel)
        })
    }

    fn prepare(&mut self, request: Uuid, channel: Channel, display: u32) {
        if self.pending_display.is_some() {
            return;
        }
        self.pending_display = Some(DisplayLease {
            request,
            owner: channel.owner,
            address: channel.remote,
            local: channel.local,
            route: channel.route,
            display,
            expires: Instant::now() + DISPLAY_LEASE_LIFETIME,
        });
    }

    fn is_tunnel_launch(&self, request: Option<&str>, channel: Channel) -> bool {
        let Some(request) = request.and_then(|value| Uuid::parse_str(value).ok()) else {
            return false;
        };
        self.pending_display.as_ref().is_some_and(|lease| {
            lease.route == ChannelRoute::Tunnel
                && lease.request == request
                && lease.same_peer(channel.owner, channel.remote, channel.local)
        })
    }

    fn close_tunnel(&mut self) {
        self.tunnel_listener.take();
        self.stop_file_tunnels();
        self.pending_display
            .take_if(|lease| lease.route == ChannelRoute::Tunnel);
    }

    fn stop_file_tunnels(&self) {
        for route in self.file_tunnels.values() {
            route.receiver.request_stop();
        }
    }

    fn live_file_tunnels(&self, owner: [u8; 32]) -> impl Iterator<Item = &FileTunnel> {
        let invite = self
            .invitation
            .as_ref()
            .filter(|invite| invite.address.is_none());
        self.file_tunnels.values().filter(move |route| {
            route.owner == owner
                && invite.is_some_and(|invite| invite.id == route.invite)
                && !route.receiver.stopping()
        })
    }

    fn consume(&mut self, request: Uuid, channel: Channel) -> Option<Preparation> {
        self.expire();
        self.pending_display
            .take_if(|lease| lease.request == request && lease.matches_channel(channel))
            .map(|lease| Preparation {
                request: lease.request,
                channel,
                display: lease.display,
            })
    }

    fn launch_display(
        &mut self,
        request: Option<&str>,
        channel: Channel,
        required: bool,
    ) -> Option<Option<Preparation>> {
        if let Some(value) = request.filter(|value| !value.is_empty()) {
            let id = Uuid::parse_str(value).ok()?;
            return self.consume(id, channel).map(Some);
        }
        if required {
            return None;
        }
        // A receiver that ignores an explicitly prepared screen must never
        // start capturing the owner's default screen by omitting the lease ID.
        self.expire();
        let pending_for_peer = self
            .pending_display
            .as_ref()
            .is_some_and(|lease| lease.owner == channel.owner && lease.address == channel.remote);
        (!pending_for_peer).then_some(None)
    }

    fn abort(&mut self, request: Uuid, channel: Channel) -> bool {
        self.expire();
        if self
            .pending_display
            .as_ref()
            .is_none_or(|lease| lease.request == request && lease.matches_channel(channel))
        {
            self.pending_display = None;
            true
        } else {
            false
        }
    }
}

fn certificate_owner(certificate: &[u8]) -> [u8; 32] {
    Sha256::digest(certificate).into()
}

fn observed_channel(
    certificate: &[u8],
    local: HostAddress,
    remote: HostAddress,
    protocol: Protocol,
) -> Channel {
    let route = if protocol == Protocol::TunnelCompanion {
        if matches!(local.ip(), IpAddr::V4(ip) if ip.is_loopback())
            && matches!(remote.ip(), IpAddr::V4(ip) if ip.is_loopback())
        {
            ChannelRoute::Tunnel
        } else {
            ChannelRoute::Unavailable
        }
    } else if enrollment_transport::local_route(local, remote) {
        ChannelRoute::Lan
    } else {
        ChannelRoute::Unavailable
    };
    Channel {
        owner: certificate_owner(certificate),
        local,
        remote,
        route,
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeviceAccessSettings {
    #[serde(default = "default_device_access_enabled")]
    enabled: bool,
    password: Option<String>,
}

fn default_device_access_enabled() -> bool {
    true
}

struct AccessConnection<'a>(&'a AtomicUsize);

impl Drop for AccessConnection<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Release);
    }
}

struct Connection(Arc<Host>);
impl Drop for Connection {
    fn drop(&mut self) {
        self.0.connections.fetch_sub(1, Ordering::Release);
    }
}

impl Host {
    fn commands(self: &Arc<Self>, diagnostics: DiagnosticsReadiness) {
        for line in io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            let line = Zeroizing::new(line);
            if line.trim() == "quit" {
                break;
            }
            let mut parts = line.split_ascii_whitespace();
            match parts.next() {
                Some("diagnostics") => {
                    if let Some(request) = parts.next().filter(|id| valid_command_id(id)) {
                        let reply = if parts.next().is_none() {
                            self.diagnostics(&diagnostics)
                        } else {
                            json!({"ok": false, "error": "invalid_request"})
                        };
                        println!("Diagnostics reply {request} {reply}");
                    }
                }
                Some(command @ ("file-peers" | "file-send" | "file-send-cancel")) => {
                    if let Some(id) = parts.next().filter(|id| valid_command_id(id)) {
                        let payload = command_payload(&line, command, id);
                        self.file_command(
                            command,
                            Uuid::parse_str(id).expect("Valid command ID"),
                            payload,
                        );
                    }
                }
                Some(
                    command @ ("file-tunnel-open" | "file-tunnel-register" | "file-tunnel-remove"),
                ) => {
                    if let Some(request) = parts.next().filter(|id| valid_command_id(id)) {
                        let payload = command_payload(&line, command, request);
                        let reply = match self.file_tunnel_command(command, payload) {
                            Ok(Some(port)) => json!({"ok": true, "port": port}),
                            Ok(None) => json!({"ok": true}),
                            Err(error) => json!({"ok": false, "error": error}),
                        };
                        println!("File tunnel reply {request} {reply}");
                    }
                }
                Some(command @ ("devices" | "unpair" | "unpair-all" | "device-enabled")) => {
                    if let Some(request) = parts.next().filter(|id| valid_command_id(id)) {
                        let result = self.device_command(command, parts);
                        let reply = match result {
                            Ok(devices) => json!({"ok": true, "devices": devices}),
                            Err(error) => json!({"ok": false, "error": error.to_string()}),
                        };
                        println!("Device reply {request} {reply}");
                        if self.revocation_pending.load(Ordering::Acquire) {
                            let _ = io::stdout().flush();
                            break;
                        }
                    }
                }
                Some(
                    command @ ("session" | "disconnect-session" | "release-session"
                    | "session-guardian"),
                ) => {
                    if let Some(request) = parts.next().filter(|id| valid_command_id(id)) {
                        let reply = self.session_command(command, parts);
                        println!("Session reply {request} {reply}");
                    }
                }
                Some("switch-display") => {
                    if let Some(request) = parts.next().filter(|id| valid_command_id(id)) {
                        self.switch_display_command(request, parts);
                    }
                }
                Some(command @ ("virtual-list" | "virtual-create" | "virtual-remove")) => {
                    if let Some(request) = parts.next().filter(|id| valid_command_id(id)) {
                        let reply = self.virtual_display_command(command, parts);
                        println!("Virtual displays reply {request} {reply}");
                    }
                }
                Some("microphone-status") => {
                    if let Some(request) = parts.next().filter(|id| valid_command_id(id)) {
                        let reply = if parts.next().is_none() {
                            self.microphone_status()
                        } else {
                            json!({"ok": false, "error": "invalid_request"})
                        };
                        println!("Microphone status reply {request} {reply}");
                    }
                }
                Some(command @ ("input-access" | "input-access-request")) => {
                    if let Some(request) = parts.next().filter(|id| valid_command_id(id)) {
                        if parts.next().is_some() {
                            println!(
                                "Input access reply {request} {}",
                                json!({"ok": false, "allowed": false, "error": "Unexpected input access arguments"})
                            );
                        } else if command == "input-access-request" {
                            request_input_access(request);
                        } else {
                            reply_input_access(request, false);
                        }
                    }
                }
                Some("gamepad-status") => {
                    if let Some(request) = parts.next().filter(|id| valid_command_id(id)) {
                        let valid = parts.next().is_none();
                        let reply = json!({"ok": valid, "authorized": valid && crate::gamepad_native::authorized()});
                        println!("Gamepad status reply {request} {reply}");
                    }
                }
                Some(command @ ("apps" | "publish-app" | "unpublish-app")) => {
                    if let Some(request) = parts.next().filter(|id| valid_command_id(id)) {
                        let payload = command_payload(&line, command, request);
                        let reply = match self.app_command(command, payload) {
                            Ok(apps) => json!({"ok": true, "apps": apps}),
                            Err(error) => json!({"ok": false, "error": error.to_string()}),
                        };
                        println!("App reply {request} {reply}");
                    }
                }
                Some(
                    command @ ("device-access"
                    | "device-access-set"
                    | "device-access-reveal-password"
                    | "device-access-verify-password"
                    | "device-access-decide"
                    | "device-access-revoke-trust"),
                ) => {
                    if let Some(request) = parts.next().filter(|id| valid_command_id(id)) {
                        let payload = command_payload(&line, command, request);
                        let reply = match self.device_access_command(command, payload) {
                            Ok(settings) => json!({"ok": true, "settings": settings}),
                            Err(error) => json!({"ok": false, "error": error.to_string()}),
                        };
                        println!("Device access reply {request} {reply}");
                    }
                }
                Some(
                    command @ ("invite-create" | "invite-list" | "invite-renew" | "invite-revoke"),
                ) => {
                    if let Some(request) = parts.next().filter(|id| valid_command_id(id)) {
                        let payload = command_payload(&line, command, request);
                        let reply = self.invitation_command(command, payload).unwrap_or_else(
                            |error| json!({"ok": false, "error": error.to_string()}),
                        );
                        println!("Invite reply {request} {reply}");
                    }
                }
                _ => {}
            }
        }
        if let Some(files) = &self.files {
            for job in files.jobs.lock().unwrap().values() {
                job.store(true, Ordering::Release);
            }
        }
        self.stopped.store(true, Ordering::Release);
    }

    fn diagnostics(&self, readiness: &DiagnosticsReadiness) -> Value {
        let Some(host_id) = readiness.host_id else {
            return json!({"ok": false, "error": "invalid_host_identity"});
        };
        let tunnel_companion = {
            let access = self.access.lock().unwrap();
            access
                .tunnel_listener
                .as_ref()
                .filter(|_| self.authority.tunnel_active())
                .and_then(|listener| listener.local_addr().ok())
                .map(|address| address.port())
        };
        json!({
            "ok": true,
            "hostId": host_id.to_string(),
            "listeners": {
                "http": readiness.http,
                "https": readiness.https,
                "companion": readiness.companion,
                "fileTransfer": readiness.file_transfer,
                "tunnelCompanion": tunnel_companion,
            },
            "features": {
                "discovery": readiness.discovery,
                "deviceAccess": self.authority.enabled(),
                "clipboard": self.clipboard.is_some(),
                "microphone": self.microphone.is_some(),
                "virtualDisplays": self.virtual_displays.lock().unwrap().available(),
                "gamepad": crate::gamepad_native::authorized(),
                "hevc": self.sessions.codecs().hevc >= 2,
                "inputAllowed": Input::has_access(),
            },
        })
    }

    fn microphone_status(&self) -> Value {
        let device = self.microphone.as_ref();
        json!({
            "ok": true,
            "enabled": device.is_some(),
            "deviceId": device.map(|device| device.uid.as_str()),
            "deviceName": device.map(|device| device.name.as_str()),
            "active": device.is_some_and(|device| device.active.load(Ordering::Acquire)),
        })
    }

    fn capture_inventory(&self) -> Result<Inventory> {
        self.sessions.wake_display_if_interactive();
        let mut inventory = Inventory::read(self.sessions.capture_path())?;
        let owned: Vec<_> = self
            .virtual_displays
            .lock()
            .unwrap()
            .displays()
            .into_iter()
            .map(|display| display.id)
            .collect();
        inventory.mark_virtual(&owned);
        Ok(inventory)
    }

    fn virtual_display_command<'a>(
        &self,
        command: &str,
        mut parts: impl Iterator<Item = &'a str>,
    ) -> Value {
        let args = [parts.next(), parts.next(), parts.next()];
        let extra = parts.next();
        let number = |value: Option<&str>| value.and_then(|value| value.parse::<u32>().ok());
        let result = match (command, args, extra) {
            ("virtual-list", [None, None, None], None) => Ok(()),
            ("virtual-create", args, None) => match args.map(number) {
                [Some(width), Some(height), Some(fps)] => {
                    let _access = self.access.lock().unwrap();
                    self.virtual_displays
                        .lock()
                        .unwrap()
                        .create(width, height, fps)
                }
                _ => Err("invalid_request"),
            },
            ("virtual-remove", [Some(id), None, None], None) => {
                match number(Some(id)).filter(|id| *id != 0) {
                    Some(id) => self.remove_virtual_display(id),
                    None => Err("invalid_request"),
                }
            }
            _ => Err("invalid_request"),
        };
        let mut virtuals = self.virtual_displays.lock().unwrap();
        let reason = virtuals.unavailable_reason();
        let available = reason.is_none();
        let displays = virtuals.displays();
        match result {
            Ok(()) => {
                json!({"ok":true, "available":available, "reason":reason, "displays":displays})
            }
            Err(error) => {
                json!({"ok":false, "available":available, "reason":reason, "displays":displays, "error":error})
            }
        }
    }

    fn remove_virtual_display(&self, id: u32) -> std::result::Result<(), &'static str> {
        let mut access = self.access.lock().unwrap();
        access.expire();
        if self.sessions.display_in_use(id)
            || access
                .pending_display
                .as_ref()
                .is_some_and(|lease| lease.display == id)
        {
            return Err("display_in_use");
        }
        self.virtual_displays.lock().unwrap().remove(id)
    }

    fn start_file_receiver(self: &Arc<Self>, files: &FileTransfers) -> Result<Receiver> {
        let tls_host = self.clone();
        let auth_host = self.clone();
        Receiver::start(
            self.bind.with_port(files.port),
            files.inbox.clone(),
            move || tls_host.identity.tls_for_mode(tls_host.authority.enabled()),
            move |certificate, id, token| {
                let _access = auth_host.access.lock().unwrap();
                auth_host.transfer_authorized(certificate)
                    && auth_host
                        .files
                        .as_ref()
                        .is_some_and(|files| files.peers.validate(certificate, id, token))
            },
        )
    }

    fn file_tunnel_command(
        self: &Arc<Self>,
        command: &str,
        payload: &str,
    ) -> std::result::Result<Option<u16>, &'static str> {
        if payload.len() > 512 {
            return Err("invalid_request");
        }
        let request: FileTunnelRequest =
            serde_json::from_str(payload).map_err(|_| "invalid_request")?;
        let mut owner = [0; 32];
        hex::decode_to_slice(&request.peer_fingerprint, &mut owner)
            .map_err(|_| "invalid_request")?;
        let parse_id = |value: &str| {
            valid_command_id(value)
                .then(|| Uuid::parse_str(value).ok())
                .flatten()
                .filter(|id| !id.is_nil())
                .ok_or("invalid_request")
        };
        let invite_id = parse_id(&request.invite_id)?;
        let route_id = parse_id(&request.route_id)?;
        let matches = |route: &FileTunnel| route.invite == invite_id && route.owner == owner;
        if command == "file-tunnel-remove" && request.port.is_none() {
            let removed = {
                let mut access = self.access.lock().unwrap();
                access
                    .file_tunnels
                    .get(&route_id)
                    .is_some_and(matches)
                    .then(|| {
                        let route = access.file_tunnels.remove(&route_id).unwrap();
                        route.receiver.request_stop();
                        route
                    })
            };
            drop(removed);
            return Ok(None);
        }

        let files = self.ready_file_transfers().ok_or("transfer_unavailable")?;
        let mut access = self.access.lock().unwrap();
        if self.stopped.load(Ordering::Acquire)
            || !self.authority.tunnel_active()
            || !access
                .invitation
                .as_ref()
                .is_some_and(|invite| invite.id == invite_id && invite.address.is_none())
        {
            return Err("invitation_inactive");
        }
        match (command, request.port) {
            ("file-tunnel-open", None) => {
                if let Some(route) = access.file_tunnels.get(&route_id) {
                    return if matches(route) && !route.receiver.stopping() {
                        Ok(Some(route.receiver.local_addr().port()))
                    } else {
                        Err("route_conflict")
                    };
                }
                if access.file_tunnels.len() >= MAX_FILE_TUNNELS {
                    return Err("transfer_busy");
                }
                let receiver = self
                    .start_tunnel_file_receiver(files, route_id, invite_id, owner)
                    .map_err(|_| "transfer_unavailable")?;
                let port = receiver.local_addr().port();
                access.file_tunnels.insert(
                    route_id,
                    FileTunnel {
                        invite: invite_id,
                        owner,
                        receiver,
                        reverse_port: None,
                        directory_v1: AtomicBool::new(false),
                    },
                );
                Ok(Some(port))
            }
            ("file-tunnel-register", Some(port)) if port != 0 => {
                if port == files.port
                    || access.file_tunnels.iter().any(|(id, route)| {
                        route.receiver.local_addr().port() == port
                            || (*id != route_id && route.reverse_port == Some(port))
                    })
                {
                    return Err("route_conflict");
                }
                let route = access
                    .file_tunnels
                    .get_mut(&route_id)
                    .filter(|route| matches(route) && !route.receiver.stopping())
                    .ok_or("route_inactive")?;
                if route.reverse_port.is_some_and(|current| current != port) {
                    return Err("route_conflict");
                }
                route.reverse_port = Some(port);
                Ok(None)
            }
            _ => Err("invalid_request"),
        }
    }

    fn start_tunnel_file_receiver(
        self: &Arc<Self>,
        files: &FileTransfers,
        route_id: Uuid,
        invite_id: Uuid,
        owner: [u8; 32],
    ) -> Result<Receiver> {
        let tls_host = Arc::downgrade(self);
        let auth_host = tls_host.clone();
        Receiver::start(
            SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
            files.inbox.clone(),
            move || {
                let host = tls_host.upgrade().context("Host stopped")?;
                let (config, mut paired) = host.identity.tls_for_mode(true)?;
                paired.retain(|cert| certificate_owner(cert.as_ref()) == owner);
                ensure!(!paired.is_empty(), "Tunnel peer is no longer paired");
                Ok((config, paired))
            },
            move |certificate, id, token| {
                let Some(host) = auth_host.upgrade() else {
                    return false;
                };
                let access = host.access.lock().unwrap();
                certificate_owner(certificate) == owner
                    && host.authority.tunnel_active()
                    && access.file_tunnels.get(&route_id).is_some_and(|route| {
                        route.invite == invite_id
                            && route.owner == owner
                            && !route.receiver.stopping()
                            && access
                                .invitation
                                .as_ref()
                                .is_some_and(|invite| invite.id == invite_id)
                    })
                    && host.transfer_authorized(certificate)
                    && host
                        .files
                        .as_ref()
                        .is_some_and(|files| files.peers.validate(certificate, id, token))
            },
        )
    }

    fn reap_file_tunnels(&self) {
        let routes = {
            let Ok(mut access) = self.access.try_lock() else {
                return;
            };
            access
                .file_tunnels
                .extract_if(|_, route| route.receiver.stopping())
                .map(|(_, route)| route)
                .collect::<Vec<_>>()
        };
        drop(routes);
    }

    fn ready_file_transfers(&self) -> Option<&FileTransfers> {
        self.files
            .as_ref()
            .filter(|files| files.ready.load(Ordering::Acquire))
    }

    // Callers hold the admission lock to serialize checks with pairing revocation.
    fn transfer_authorized(&self, certificate: &[u8]) -> bool {
        self.admitted(certificate).unwrap_or(false)
    }

    fn file_command(self: &Arc<Self>, command: &str, request: Uuid, payload: &str) {
        match command {
            "file-peers" => {
                let reply = match self.ready_file_transfers().filter(|_| payload.is_empty()) {
                    Some(files) => {
                        let access = self.access.lock().unwrap();
                        let tunnel_active = self.authority.tunnel_active();
                        let peers: Vec<_> = files
                            .peers
                            .list()
                            .iter()
                            .filter_map(|(id, peer)| {
                                let certificate = peer.certificate().ok()?;
                                self.transfer_authorized(&certificate).then(|| {
                                    let (mut tunneled, mut tunnel_directory) = (false, false);
                                    if tunnel_active {
                                        for route in access
                                            .live_file_tunnels(certificate_owner(&certificate))
                                            .filter(|route| route.reverse_port.is_some())
                                        {
                                            tunneled = true;
                                            tunnel_directory |=
                                                route.directory_v1.load(Ordering::Acquire);
                                        }
                                    }
                                    serde_json::to_value(peer.summary(
                                        id.clone(),
                                        tunneled,
                                        tunnel_directory,
                                    ))
                                    .expect("Serializable file peer")
                                })
                            })
                            .collect();
                        json!({"ok": true, "peers": peers})
                    }
                    None => json!({"ok": false, "error": "transfer_unavailable"}),
                };
                println!("File peers reply {request} {reply}");
            }
            "file-send" => {
                if let Err(error) = self.start_file_send(request, payload) {
                    file_send_reply(request, Err(error));
                }
            }
            "file-send-cancel" if payload.is_empty() => {
                if let Some(files) = &self.files {
                    if let Some(job) = files.jobs.lock().unwrap().get(&request) {
                        job.store(true, Ordering::Release);
                    }
                }
            }
            _ => (),
        }
    }

    fn start_file_send(
        self: &Arc<Self>,
        request: Uuid,
        payload: &str,
    ) -> std::result::Result<(), &'static str> {
        let files = self.ready_file_transfers().ok_or("transfer_unavailable")?;
        let args: FileSendRequest = serde_json::from_str(payload).map_err(|_| "invalid_request")?;
        let mut fingerprint = [0; 32];
        hex::decode_to_slice(&args.peer_id, &mut fingerprint).map_err(|_| "invalid_request")?;
        if !args.path.is_absolute() {
            return Err("invalid_request");
        }
        let (peer, endpoints) = {
            let access = self.access.lock().unwrap();
            let peer = files
                .peers
                .get(&hex::encode(fingerprint))
                .ok_or("peer_unavailable")?;
            if !self.transfer_authorized(&peer.certificate().map_err(|_| "peer_unavailable")?) {
                return Err("peer_unavailable");
            }
            let mut endpoints = Vec::new();
            if self.authority.tunnel_active() {
                endpoints.extend(access.live_file_tunnels(fingerprint).filter_map(|route| {
                    if args.directory && !route.directory_v1.load(Ordering::Acquire) {
                        return None;
                    }
                    Some(SendEndpoint::tunnel(
                        route.reverse_port?,
                        route.receiver.stop_token(),
                    ))
                }));
            }
            if !args.directory || peer.directory_ready() {
                endpoints.extend(peer.lan_addresses().map(SendEndpoint::lan));
            }
            if endpoints.is_empty() {
                return Err(if args.directory {
                    "directory_unsupported"
                } else {
                    "peer_unreachable"
                });
            }
            (peer, endpoints)
        };
        let mut jobs = files.jobs.lock().unwrap();
        if jobs.contains_key(&request) {
            return Ok(());
        }
        if jobs.len() >= MAX_FILE_SENDS {
            return Err("transfer_busy");
        }
        let canceled = Arc::new(AtomicBool::new(false));
        jobs.insert(request, canceled.clone());
        let host = self.clone();
        let worker = thread::Builder::new()
            .name("piulink-file-send".into())
            .spawn(move || {
                let files = host.files.as_ref().expect("File transfer enabled");
                let target = SendTarget {
                    endpoints: &endpoints,
                    fingerprint,
                    device_id: &peer.device_id,
                    token: &peer.token,
                };
                let authorize = |cert: &[u8]| {
                    let _access = host.access.lock().unwrap();
                    host.transfer_authorized(cert)
                        && files.peers.validate(cert, &peer.device_id, &peer.token)
                };
                let progress = |sent, total| {
                    println!(
                        "File send progress {request} {}",
                        json!({"sent": sent, "total": total})
                    )
                };
                let result = if args.directory {
                    transfer::send_directory(
                        &args.path,
                        target,
                        &files.identity,
                        authorize,
                        &canceled,
                        progress,
                    )
                } else {
                    transfer::send_file(
                        &args.path,
                        target,
                        &files.identity,
                        authorize,
                        &canceled,
                        progress,
                    )
                };
                files.jobs.lock().unwrap().remove(&request);
                let result = result.map_err(|error| {
                    if canceled.load(Ordering::Acquire) {
                        "cancelled"
                    } else if error.is::<transfer::FolderPreparationFailed>() {
                        "folder_prepare_failed"
                    } else {
                        "transfer_failed"
                    }
                });
                file_send_reply(request, result);
            });
        if worker.is_err() {
            jobs.remove(&request);
            return Err("transfer_unavailable");
        }
        Ok(())
    }

    fn device_access_command(&self, command: &str, payload: &str) -> Result<Value> {
        let mut access = self.access.lock().unwrap();
        match command {
            "device-access" if payload.is_empty() => (),
            "device-access-reveal-password" if payload.is_empty() => {
                return Ok(json!({"currentPassword": self.authority.current_password()}));
            }
            "device-access-set" => {
                ensure!(payload.len() <= 4096, "Invalid device access settings");
                let settings: DeviceAccessSettings = serde_json::from_str(payload)
                    .map_err(|_| anyhow::anyhow!("Invalid device access settings"))?;
                ensure!(settings.enabled, "device access is always enabled");
                let password = settings.password.map(Zeroizing::new);
                let changed = password.is_some();
                let password = password.as_ref().map(|value| value.as_str());
                self.authority.configure(true, password)?;
                if changed {
                    access.pending_display = None;
                    access.invitation = None;
                    access.close_tunnel();
                    if let Some(approval) = &mut access.approval {
                        approval.sender.take();
                    }
                }
            }
            "device-access-verify-password" => {
                ensure!(payload.len() <= 1024, "Invalid password request");
                #[derive(Deserialize)]
                struct PasswordCheck {
                    password: String,
                }
                let check: PasswordCheck = serde_json::from_str(payload)
                    .map_err(|_| anyhow::anyhow!("请输入本机连接密码"))?;
                let candidate = Zeroizing::new(check.password);
                self.authority
                    .verify_local_password(&candidate)
                    .map_err(|message| anyhow::anyhow!(message))?;
            }
            "device-access-revoke-trust" => {
                let owner = self.authority.revoke_trust(payload)?;
                access.pending_display.take_if(|lease| lease.owner == owner);
                if let Some(approval) = access
                    .approval
                    .as_mut()
                    .filter(|approval| approval.owner == owner)
                {
                    approval.sender.take();
                }
            }
            "device-access-decide" => {
                let mut fields = payload.split_ascii_whitespace();
                let id = fields
                    .next()
                    .filter(|id| valid_command_id(id))
                    .and_then(|id| Uuid::parse_str(id).ok())
                    .context("Invalid approval ID")?;
                let choice = match (fields.next(), fields.next()) {
                    (Some("once"), None) => Decision::Once,
                    (Some("trust"), None) => Decision::Trust,
                    (Some("deny"), None) => Decision::Deny,
                    _ => bail!("Invalid owner decision"),
                };
                let pending = access
                    .approval
                    .as_mut()
                    .filter(|pending| pending.id == id)
                    .context("Approval is no longer pending")?;
                ensure!(
                    pending.can_trust || !matches!(choice, Decision::Trust),
                    "This request can only be approved once"
                );
                pending
                    .sender
                    .take()
                    .context("Approval is no longer pending")?
                    .send(choice)
                    .map_err(|_| anyhow::anyhow!("Client no longer waiting for approval"))?;
            }
            _ => bail!("Invalid device access command"),
        }
        Ok(json!({
            "enabled": true,
            "hasPassword": self.authority.has_password(),
            "hostFingerprint": self.authority.host_pin(),
            "trustedDevices": self.authority.trusted_devices(),
        }))
    }

    fn invitation_command(&self, command: &str, payload: &str) -> Result<Value> {
        let mut access = self.access.lock().unwrap();
        let addresses = enrollment_transport::invitation_addresses(self.bind.ip());
        if !self.authority.invitation_active()
            || access
                .invitation
                .as_ref()
                .and_then(|invite| invite.address)
                .is_some_and(|address| !addresses.contains(&address))
        {
            self.authority.close_invitation();
            access.invitation = None;
            access.close_tunnel();
        }
        let secret = match command {
            "invite-list" if payload.is_empty() => None,
            "invite-create" => {
                ensure!(
                    self.authority.enabled(),
                    "Enable device access to create an invitation"
                );
                let host_id =
                    Uuid::parse_str(&self.identity.id).context("Invalid Host identity")?;
                ensure!(!host_id.is_nil(), "Invalid Host identity");
                let expires_at_unix_seconds = invitations_expiry()?;
                let (address, secret) = if payload == "p2p" {
                    ensure!(
                        self.port == DEFAULT_GAMESTREAM_PORT,
                        "P2P invitations require the standard Host ports"
                    );
                    ensure!(
                        self.bind.ip().is_unspecified() || self.bind == network::loopback_v4(),
                        "P2P invitations require the Host to listen on 127.0.0.1"
                    );
                    let listener = if access.tunnel_listener.is_none() {
                        let listener =
                            TcpListener::bind((Ipv4Addr::LOCALHOST, PRIVATE_COMPANION_PORT))
                                .context("P2P Host Companion listener")?;
                        listener.set_nonblocking(true)?;
                        Some(listener)
                    } else {
                        None
                    };
                    let secret = self.authority.mint_tunnel_invitation()?;
                    access.stop_file_tunnels();
                    if let Some(listener) = listener {
                        access.tunnel_listener = Some(listener);
                    }
                    access
                        .pending_display
                        .take_if(|lease| lease.route == ChannelRoute::Tunnel);
                    (None, secret)
                } else {
                    let address: Ipv4Addr =
                        payload.parse().context("Select a Host IPv4 address")?;
                    ensure!(
                        addresses.contains(&address),
                        "Selected address is unavailable on this Host"
                    );
                    let secret = self.authority.mint_invitation(IpAddr::V4(address))?;
                    access.close_tunnel();
                    (Some(address), secret)
                };
                access.invitation = Some(ActiveInvitation {
                    id: Uuid::new_v4(),
                    address,
                    expires_at_unix_seconds,
                });
                Some(Zeroizing::new(hex::encode_upper(secret.as_ref())))
            }
            "invite-renew" => {
                let expires_at_unix_seconds = invitations_expiry()?;
                let invite = active_invitation(&mut access, payload)?;
                ensure!(
                    invite.address.is_none() && self.authority.renew_tunnel_invitation(),
                    "P2P invitation is no longer active"
                );
                invite.expires_at_unix_seconds = expires_at_unix_seconds;
                None
            }
            "invite-revoke" => {
                active_invitation(&mut access, payload)?;
                self.authority.close_invitation();
                access.invitation = None;
                access.close_tunnel();
                None
            }
            _ => bail!("Invalid invitation command"),
        };
        let invitation = access.invitation.as_ref().map(|invite| {
            let mut response = json!({
                "id": invite.id.to_string(),
                "hostId": self.identity.id,
                "hostFingerprint": self.authority.host_pin(),
                "addresses": invite.address.iter().map(Ipv4Addr::to_string).collect::<Vec<_>>(),
                "mode": if invite.address.is_some() { "direct" } else { "p2p" },
                "httpPort": self.port,
                "expiresAtUnixSeconds": invite.expires_at_unix_seconds,
            });
            if let Some(secret) = &secret {
                response["secret"] = json!(secret.as_str());
            }
            response
        });
        let addresses: Vec<_> = addresses
            .into_iter()
            .map(|address| address.to_string())
            .collect();
        Ok(json!({"ok": true, "addresses": addresses, "invitation": invitation}))
    }

    fn app_command(&self, command: &str, payload: &str) -> Result<Vec<Application>> {
        let _access = self.access.lock().unwrap();
        match command {
            "apps" if payload.is_empty() => self.catalog.list(),
            "publish-app" => self.catalog.publish(payload),
            "unpublish-app" => {
                let id = payload.parse::<i32>().context("Invalid application ID")?;
                ensure!(id > 0, "Invalid application ID");
                self.catalog.unpublish(id)
            }
            _ => bail!("Invalid application command"),
        }
    }

    fn session_command<'a>(
        &self,
        command: &str,
        mut arguments: impl Iterator<Item = &'a str>,
    ) -> Value {
        let _access = self.access.lock().unwrap();
        let result = match (command, arguments.next(), arguments.next()) {
            ("session", None, None) => Ok(()),
            ("session-guardian", Some(value), None) => value.parse::<bool>()
                .context("Invalid session guardian setting")
                .and_then(|enabled| {
                    identity::save(&self.guardian_path, &json!(enabled))?;
                    self.sessions.set_guardian(enabled);
                    Ok(())
                }),
            ("disconnect-session", Some(id), None) if valid_command_id(id) => Uuid::parse_str(id)
                .context("Invalid session ID")
                .and_then(|id| {
                    ensure!(self.sessions.disconnect(id), "Session is no longer active");
                    Ok(())
                }),
            ("release-session", Some(id), None) if valid_command_id(id) => Uuid::parse_str(id)
                .context("Invalid session ID")
                .and_then(|id| {
                    ensure!(self.sessions.release_retained(id), "retained_session_changed");
                    Ok(())
                }),
            _ => Err(anyhow::anyhow!("Invalid session command")),
        };
        let (session, retained) = self.sessions.overview();
        let retained = retained.map(|id| id.to_string());
        let guardian_enabled = self.sessions.guardian_enabled();
        match result {
            Ok(()) => {
                json!({"ok": true, "session": session, "retainedSessionId": retained, "guardianEnabled": guardian_enabled})
            }
            Err(error) => {
                json!({"ok": false, "error": error.to_string(), "session": session, "retainedSessionId": retained, "guardianEnabled": guardian_enabled})
            }
        }
    }

    fn switch_display_command<'a>(
        self: &Arc<Self>,
        request: &str,
        mut arguments: impl Iterator<Item = &'a str>,
    ) {
        let session = arguments
            .next()
            .filter(|id| valid_command_id(id))
            .and_then(|id| Uuid::parse_str(id).ok());
        let target = arguments
            .next()
            .and_then(|display| display.parse::<u32>().ok())
            .filter(|display| *display != 0);
        let (Some(session), Some(target), None) = (session, target, arguments.next()) else {
            self.reply_display_switch(request, Err("invalid_request"));
            return;
        };
        if self.local_display_switch.swap(true, Ordering::AcqRel) {
            self.reply_display_switch(request, Err("display_switching"));
            return;
        }
        let host = self.clone();
        let id = request.to_owned();
        if thread::Builder::new()
            .name("piulink-display-switch".into())
            .spawn(move || {
                let ticket = {
                    let _access = host.access.lock().unwrap();
                    host.sessions.switch_local_display(session, target)
                };
                let result = match ticket {
                    Some(update) => update
                        .and_then(|ticket| ticket.wait())
                        .map(|display| (session, display.display))
                        .map_err(|error| error.code()),
                    None => Err("session_required"),
                };
                host.reply_display_switch(&id, result);
                host.local_display_switch.store(false, Ordering::Release);
            })
            .is_err()
        {
            self.local_display_switch.store(false, Ordering::Release);
            self.reply_display_switch(request, Err("output_unavailable"));
        }
    }

    fn reply_display_switch(
        &self,
        request: &str,
        result: std::result::Result<(Uuid, u32), &'static str>,
    ) {
        let (session, retained) = self.sessions.overview();
        let retained = retained.map(|id| id.to_string());
        let result = result.and_then(|(id, display)| {
            let active = session
                .as_ref()
                .filter(|active| active.id == id.to_string())
                .ok_or("session_required")?;
            (active.display_id == Some(display))
                .then_some(())
                .ok_or("outputs_changed")
        });
        let reply = match result {
            Ok(()) => json!({"ok": true, "session": session, "retainedSessionId": retained}),
            Err(error) => {
                json!({"ok": false, "error": error, "session": session, "retainedSessionId": retained})
            }
        };
        println!("Session reply {request} {reply}");
    }

    fn device_command<'a>(
        &self,
        command: &str,
        mut arguments: impl Iterator<Item = &'a str>,
    ) -> Result<Vec<Value>> {
        match (
            command,
            arguments.next(),
            arguments.next(),
            arguments.next(),
        ) {
            ("devices", None, None, None) => self.paired_devices(),
            ("unpair-all", None, None, None) => self.revoke_all_clients(),
            ("unpair", Some(id), None, None) if valid_command_id(id) => {
                self.change_client(paired_clients::Change::Remove(id))
            }
            ("device-enabled", Some(id), Some(enabled), None) if valid_command_id(id) => self
                .change_client(paired_clients::Change::Enable(
                    id,
                    enabled.parse().context("Invalid device enabled setting")?,
                )),
            _ => bail!("Invalid paired device command"),
        }
    }

    fn paired_devices(&self) -> Result<Vec<Value>> {
        let listing = paired_clients::list(&self.identity.state()?)?;
        let rows = listing["named_certs"]
            .as_array()
            .context("Invalid pairing list")?;
        Ok(rows
            .iter()
            .map(|device| {
                json!({
                    "id": device["uuid"],
                    "name": device["name"],
                    "enabled": device["enabled"],
                })
            })
            .collect())
    }

    fn revoke_all_clients(&self) -> Result<Vec<Value>> {
        let mut access = self.access.lock().unwrap();
        ensure!(self.authorization_open(), BULK_UNPAIR_PENDING);
        let profile = self.identity.profile();
        let intent = match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(profile.join(BULK_UNPAIR_MARKER))
        {
            Ok(intent) => intent,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                self.revocation_pending.store(true, Ordering::Release);
                bail!(BULK_UNPAIR_PENDING);
            }
            Err(error) => {
                eprintln!("Could not start device revocation: {error}");
                bail!("bulk_revocation_unavailable");
            }
        };
        self.revocation_pending.store(true, Ordering::Release);
        access.pending_display = None;
        access.approval = None;
        access.invitation = None;
        access.close_tunnel();
        self.sessions.stop_clients(|_| true);
        if let Some(files) = &self.files {
            for job in files.jobs.lock().unwrap().values() {
                job.store(true, Ordering::Release);
            }
        }

        // The exclusive profile lock spans startup recovery and the Host lifetime.
        let result = (|| -> Result<()> {
            intent.sync_all()?;
            fs::File::open(profile)?.sync_all()?;
            finish_bulk_unpair(
                profile,
                &self.identity,
                &self.authority,
                self.files.as_ref().map(|files| &files.peers),
            )
        })();
        if let Err(error) = result {
            eprintln!("Device revocation requires recovery: {error}");
            bail!(BULK_UNPAIR_PENDING);
        }
        self.revocation_pending.store(false, Ordering::Release);
        Ok(Vec::new())
    }

    fn change_client(&self, change: paired_clients::Change<'_>) -> Result<Vec<Value>> {
        // Hold the admission lock through the durable update and session stop.
        // An in-flight HTTPS request must check the current identity again.
        let mut access = self.access.lock().unwrap();
        let result = self.identity.change_clients_with(change, |revoked| {
            for certificate in revoked {
                let owner = certificate_owner(certificate.as_ref());
                self.authority.revoke(owner)?;
                if let Some(files) = &self.files {
                    files.peers.remove(certificate.as_ref())?;
                }
                if let Some(approval) = access
                    .approval
                    .as_mut()
                    .filter(|approval| approval.owner == owner)
                {
                    approval.sender.take();
                }
            }
            Ok(())
        })?;
        ensure!(result.found, "Device is no longer paired");
        for route in access.file_tunnels.values() {
            if result
                .revoked
                .iter()
                .any(|cert| certificate_owner(cert.as_ref()) == route.owner)
            {
                route.receiver.request_stop();
            }
        }
        access.pending_display.take_if(|lease| {
            result
                .revoked
                .iter()
                .any(|cert| certificate_owner(cert.as_ref()) == lease.owner)
        });
        self.sessions
            .stop_clients(|owner| result.revoked.iter().any(|cert| cert.as_ref() == owner));
        self.paired_devices()
    }

    fn accept_tunnel(self: &Arc<Self>) -> Result<()> {
        let socket = {
            let Ok(mut access) = self.access.try_lock() else {
                return Ok(());
            };
            let Some(listener) = access.tunnel_listener.as_ref() else {
                return Ok(());
            };
            if !self.authority.tunnel_active() {
                self.authority.close_invitation();
                access.invitation = None;
                access.close_tunnel();
                return Ok(());
            }
            match listener.accept() {
                Ok((socket, _)) => socket,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                Err(error) => return Err(error.into()),
            }
        };
        self.accept(socket, Protocol::TunnelCompanion);
        Ok(())
    }

    fn accept(self: &Arc<Self>, stream: TcpStream, protocol: Protocol) {
        if self.connections.fetch_add(1, Ordering::Acquire) >= MAX_CLIENTS {
            self.connections.fetch_sub(1, Ordering::Release);
            return;
        }
        let connection = Connection(self.clone());
        let _ = thread::Builder::new()
            .name("piulink-host-http".into())
            .spawn(move || {
                if let Err(error) = connection.0.serve(stream, protocol) {
                    eprintln!("PiuLink {protocol:?} connection closed: {error}");
                }
                drop(connection);
            });
    }

    fn serve(&self, mut socket: TcpStream, protocol: Protocol) -> Result<()> {
        socket.set_nonblocking(false)?;
        let local = HostAddress::from(socket.local_addr()?);
        let remote = HostAddress::from(socket.peer_addr()?);
        let deadline = Instant::now() + REQUEST_TIMEOUT;
        socket.set_read_timeout(Some(Duration::from_secs(2)))?;
        socket.set_write_timeout(Some(Duration::from_secs(3)))?;
        if protocol == Protocol::Http {
            return self.request(&mut socket, local, remote, None, deadline);
        }
        let route = observed_channel(&[], local, remote, protocol).route;
        if protocol == Protocol::TunnelCompanion && !self.authority.tunnel_active() {
            return Ok(());
        }
        if protocol.is_companion() {
            let mut prefix = [0];
            if socket.peek(&mut prefix)? != 1 {
                return Ok(());
            }
            match prefix[0] {
                DISCOVER if self.authority.enabled() && route == ChannelRoute::Lan => {
                    socket.read_exact(&mut prefix)?;
                    socket.write_all(self.authority.host_pin().as_bytes())?;
                    return Ok(());
                }
                AUTHENTICATE if self.authority.enabled() && route != ChannelRoute::Unavailable => {
                    socket.read_exact(&mut prefix)?;
                    return self.serve_device_access(socket, local, remote, protocol, deadline);
                }
                TLS_HANDSHAKE => (),
                _ => return Ok(()),
            }
        }
        let (tls, paired) = self.identity.tls_for_mode(self.authority.enabled())?;
        let mut stream = handshake(socket, tls, deadline)?;
        let owner = peer_certificate(&stream)?;
        ensure!(
            paired.iter().any(|cert| cert.as_ref() == owner),
            "client certificate is not paired"
        );
        if protocol.is_companion() {
            let channel = observed_channel(&owner, local, remote, protocol);
            self.companion_request(&mut stream, channel, &owner, deadline)?;
        } else {
            self.request(&mut stream, local, remote, Some(&owner), deadline)?;
        }
        stream.conn.send_close_notify();
        stream.flush()?;
        Ok(())
    }

    fn serve_device_access(
        &self,
        socket: TcpStream,
        local: HostAddress,
        remote: HostAddress,
        protocol: Protocol,
        deadline: Instant,
    ) -> Result<()> {
        if !self.authorization_open() {
            return Ok(());
        }
        if self.access_connections.fetch_add(1, Ordering::Acquire) >= MAX_ACCESS_CLIENTS {
            self.access_connections.fetch_sub(1, Ordering::Release);
            return Ok(());
        }
        let _slot = AccessConnection(&self.access_connections);
        let mut stream = handshake(socket, self.enrollment_tls.clone(), deadline)?;
        let certificate = peer_certificate(&stream)?;
        let channel = observed_channel(&certificate, local, remote, protocol);
        let challenge = self
            .authority
            .begin(channel, protocol == Protocol::Companion);
        let response = write_frame(
            &mut stream,
            &ChallengeResponse {
                nonce: challenge.as_ref().map(|challenge| challenge.nonce.as_str()),
            },
        );
        if let Some(challenge) = challenge {
            let result = response.and_then(|()| {
                let proof = read_frame::<Proof>(&mut DeadlineReader {
                    stream: &mut stream,
                    deadline,
                })?;
                let outcome = self.authority.evaluate(&challenge, proof)?;
                let outcome = match outcome {
                    Outcome::Approval(approval) => {
                        self.wait_owner(&mut stream, channel, approval)?
                    }
                    outcome => outcome,
                };
                let reply = match outcome {
                    Outcome::Reply(reply) => reply,
                    Outcome::Enrollment(enrollment) => {
                        let _access = self.access.lock().unwrap();
                        if !self.authorization_open() {
                            return write_frame(&mut stream, &Reply::new("Unavailable"));
                        }
                        self.authority
                            .enroll(enrollment, |name| {
                                self.identity
                                    .authorize_device_access(&certificate_pem(&certificate), name)
                            })
                            .unwrap_or_else(|error| {
                                eprintln!("Device access enrollment failed: {error}");
                                Reply::new("Unavailable")
                            })
                    }
                    Outcome::Approval(_) => Reply::new("Unavailable"),
                };
                write_frame(&mut stream, &reply)
            });
            self.authority.end(challenge.id);
            result?;
        } else {
            response?;
        }
        stream.conn.send_close_notify();
        stream.flush()?;
        Ok(())
    }

    fn wait_owner(
        &self,
        stream: &mut StreamOwned<ServerConnection, TcpStream>,
        channel: Channel,
        approval: Approval,
    ) -> Result<Outcome> {
        stream
            .sock
            .set_read_timeout(Some(Duration::from_millis(100)))?;
        let id = approval.id;
        let receiver = {
            let mut access = self.access.lock().unwrap();
            if !self.authorization_open() || !self.authority.approval_pending(&approval) {
                return Ok(Outcome::Reply(Reply::new("Unavailable")));
            }
            if access.approval.is_some() {
                return Ok(Outcome::Reply(Reply::new("RateLimited")));
            }
            let (sender, receiver) = mpsc::sync_channel(1);
            access.approval = Some(PendingApproval {
                id,
                owner: channel.owner,
                sender: Some(sender),
                can_trust: approval.can_trust,
            });
            let event = json!({
                "id": id.to_string(),
                "name": approval.name,
                "address": network::address_text(channel.remote),
                "fingerprint": approval.can_trust.then_some(approval.fingerprint.as_str()),
                "canTrust": approval.can_trust,
            });
            println!("Device access approval {event}");
            receiver
        };
        let deadline = Instant::now() + APPROVAL_TIMEOUT;
        let mut heartbeat = [0];
        let decision = loop {
            if Instant::now() >= deadline {
                break Err("ApprovalTimedOut");
            }
            if self.stopped.load(Ordering::Acquire) {
                break Err("ApprovalInterrupted");
            }
            match receiver.try_recv() {
                Ok(decision) => break Ok(decision),
                Err(mpsc::TryRecvError::Disconnected) => break Err("ApprovalInterrupted"),
                Err(mpsc::TryRecvError::Empty) => (),
            }
            match stream.read(&mut heartbeat) {
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock
                            | io::ErrorKind::TimedOut
                            | io::ErrorKind::Interrupted
                    ) =>
                {
                    ()
                }
                _ => break Err("ApprovalInterrupted"),
            }
        };
        {
            let mut access = self.access.lock().unwrap();
            access.approval.take_if(|pending| pending.id == id);
            println!("Device access approval ended {id}");
        }
        match decision {
            Ok(decision) => self.authority.decide(approval, decision),
            Err(status) => Ok(Outcome::Reply(Reply::new(status))),
        }
    }

    fn companion_request(
        &self,
        stream: &mut StreamOwned<ServerConnection, TcpStream>,
        channel: Channel,
        certificate: &[u8],
        deadline: Instant,
    ) -> Result<()> {
        let request =
            match read_companion_request(&mut DeadlineReader { stream, deadline }, deadline) {
                Ok(request) => request,
                Err(error) => {
                    return companion_reply(
                        stream,
                        error.status,
                        json!({"error": error.code}),
                        None,
                    );
                }
            };
        if let Some(session) = request.microphone_session {
            return self.microphone_request(stream, channel, certificate, session);
        }
        let (status, body) = self.companion_response(&request, channel, certificate)?;
        let allow = (status == 405).then_some(
            if matches!(request.path.as_str(), "/v1/displays" | MICROPHONE_PATH) {
                "GET"
            } else {
                "POST"
            },
        );
        companion_reply(stream, status, body, allow)
    }

    fn microphone_token(
        &self,
        certificate: &[u8],
        channel: Channel,
        session: Uuid,
    ) -> Option<Arc<AtomicBool>> {
        let _access = self.access.lock().unwrap();
        if self.stopped.load(Ordering::Acquire)
            || !self.admitted(certificate).unwrap_or(false)
            || (channel.route == ChannelRoute::Tunnel && !self.authority.route_enabled(channel))
        {
            return None;
        }
        self.sessions
            .prepared_session_token(certificate, channel, session)
    }

    fn microphone_request(
        &self,
        stream: &mut StreamOwned<ServerConnection, TcpStream>,
        channel: Channel,
        certificate: &[u8],
        session: Uuid,
    ) -> Result<()> {
        let reject = |stream: &mut StreamOwned<ServerConnection, TcpStream>, status, error| {
            companion_reply(stream, status, json!({"error": error}), None)
        };
        let Some(token) = self.microphone_token(certificate, channel, session) else {
            return reject(stream, 403, "microphone_session_inactive");
        };
        let Some(device) = &self.microphone else {
            return reject(stream, 503, "virtual_microphone_unavailable");
        };
        let Some(_connection) = device.claim() else {
            return reject(stream, 409, "microphone_busy");
        };
        let mut output = match microphone::Output::open(
            &device.helper,
            &device.uid,
            &device.name,
            device.default_input_route.as_deref(),
        ) {
            Ok(output) => output,
            Err(_) => return reject(stream, 503, "virtual_microphone_unavailable"),
        };
        let current = || {
            !token.load(Ordering::Acquire)
                && self
                    .microphone_token(certificate, channel, session)
                    .is_some_and(|current| Arc::ptr_eq(&token, &current))
        };
        if !current() {
            return reject(stream, 403, "microphone_session_inactive");
        }
        stream.sock.set_nodelay(true)?;
        stream.sock.set_read_timeout(Some(MICROPHONE_POLL))?;
        stream.sock.set_write_timeout(Some(MICROPHONE_POLL))?;
        microphone_upgrade(stream, output.name())?;
        device.active.store(true, Ordering::Release);
        // Errors after the 101 must close the upgraded channel without
        // writing a JSON response into the PCM transport.
        let _ = microphone::stream(stream, &mut output, current);
        Ok(())
    }

    fn companion_response(
        &self,
        request: &CompanionRequest,
        channel: Channel,
        certificate: &[u8],
    ) -> Result<(u16, Value)> {
        let mut access = self.access.lock().unwrap();
        let protected = self.authority.enabled();
        if !self.identity.authorized_for_mode(certificate, protected)? {
            return Ok((403, json!({"error": "device_not_paired"})));
        }
        if channel.route == ChannelRoute::Tunnel && !self.authority.route_enabled(channel) {
            return Ok((403, json!({"error": "device_authorization_required"})));
        }
        let fallback = self.sessions.configured_display();
        let response = match (request.method.as_str(), request.path.as_str()) {
            ("POST", transfer_peers::PAIR_PATH) => {
                self.file_pair(request, channel, certificate, &access)
            }
            ("POST", INPUT_STATUS_PATH) => {
                return Ok(self.input_status(&request.body, channel, certificate, access));
            }
            ("POST", displays::SESSION_PATH) => {
                return self.session_displays(&request.body, channel, certificate, access);
            }
            ("POST", clipboard::PATH) => {
                let Some(helper) = &self.clipboard else {
                    return Ok((404, json!({"error": "unsupported"})));
                };
                let Some(command) = clipboard::Request::parse(&request.body) else {
                    return Ok((400, json!({"error": "invalid_clipboard"})));
                };
                match self.sessions.with_prepared_session(
                    certificate,
                    channel,
                    command.id,
                    |_, stop| clipboard::exchange(helper, &command, stop),
                ) {
                    None => (403, json!({"error": "session_required"})),
                    Some(Ok(Some(snapshot))) => (200, serde_json::to_value(snapshot)?),
                    Some(Ok(None)) => (409, json!({"error": "clipboard_busy"})),
                    Some(Err(_)) => (503, json!({"error": "clipboard_unavailable"})),
                }
            }
            ("GET", "/v1/displays") => match self.capture_inventory() {
                Ok(inventory) => (200, inventory.response(&self.identity.id, fallback)),
                Err(error) => {
                    eprintln!("Display inventory unavailable: {error}");
                    (503, json!({"error": "display_inventory_unavailable"}))
                }
            },
            ("POST", "/v1/displays/select") => {
                if self.sessions.busy() {
                    return Ok((409, json!({"error": "stream_active"})));
                }
                let inventory = match self.capture_inventory() {
                    Ok(inventory) => inventory,
                    Err(error) => {
                        eprintln!("Display inventory unavailable: {error}");
                        return Ok((503, json!({"error": "display_inventory_unavailable"})));
                    }
                };
                let prepared = match inventory.selection(&request.body, fallback) {
                    Ok(prepared) => prepared,
                    Err(error) => return Ok((error.status, json!({"error": error.code}))),
                };
                if !access.can_prepare(prepared.request, channel, prepared.display) {
                    return Ok((
                        409,
                        json!({"error": "display_preparing", "retrySamePermit": protected}),
                    ));
                }
                let authorized = match prepared.permit.as_ref() {
                    Some(permit) if protected => {
                        self.authority.reserve(permit, channel, prepared.request)
                            && self.authority.consume(permit, channel, prepared.request)
                    }
                    None => !protected,
                    _ => false,
                };
                if !authorized {
                    return Ok((403, json!({"error": "device_authorization_required"})));
                }
                access.prepare(prepared.request, channel, prepared.display);
                (
                    200,
                    json!({"status": "ready", "requestId": prepared.request.to_string()}),
                )
            }
            ("POST", "/v1/displays/lease") => match displays::abort_request(&request.body) {
                Ok(id) if access.abort(id, channel) => (200, json!({"status": "accepted"})),
                Ok(_) => (409, json!({"status": "conflict"})),
                Err(error) => (error.status, json!({"error": error.code})),
            },
            (
                _,
                "/v1/displays"
                | "/v1/displays/select"
                | "/v1/displays/lease"
                | clipboard::PATH
                | INPUT_STATUS_PATH
                | displays::SESSION_PATH
                | MICROPHONE_PATH
                | transfer_peers::PAIR_PATH,
            ) => (405, json!({"error": "method_not_allowed"})),
            _ => (404, json!({"error": "unsupported"})),
        };
        Ok(response)
    }

    fn input_status(
        &self,
        body: &[u8],
        channel: Channel,
        certificate: &[u8],
        access: MutexGuard<'_, AccessState>,
    ) -> (u16, Value) {
        let Some((id, action)) = InputStatusRequest::parse(body) else {
            return (400, json!({"error": "invalid_request"}));
        };
        if matches!(action, InputStatusAction::VirtualMicrophoneUse) {
            let Some(token) = self
                .sessions
                .prepared_session_token(certificate, channel, id)
            else {
                return (403, json!({"error": "session_required"}));
            };
            drop(access);
            let usage = self.microphone.as_ref().and_then(RemoteMicrophone::supported_use);
            return if self
                .microphone_token(certificate, channel, id)
                .is_some_and(|current| Arc::ptr_eq(&token, &current))
            {
                (200, json!({"supported": usage.is_some(), "active": usage.unwrap_or(false)}))
            } else {
                (403, json!({"error": "session_required"}))
            };
        }
        match self
            .sessions
            .with_prepared_session(certificate, channel, id, |display, _| action.probe(display))
        {
            Some(Some(status)) => (200, status),
            Some(None) => (503, json!({"error": "input_unavailable"})),
            None => (403, json!({"error": "session_required"})),
        }
    }

    fn session_displays(
        &self,
        body: &[u8],
        channel: Channel,
        certificate: &[u8],
        mut access: MutexGuard<'_, AccessState>,
    ) -> Result<(u16, Value)> {
        let error = |status, code| (status, json!({"error": code}));
        let (id, action) = match displays::session_request(body) {
            Ok(command) => command,
            Err(rejection) => return Ok(error(rejection.status, rejection.code)),
        };
        let Some(session) = self
            .sessions
            .prepared_session_token(certificate, channel, id)
        else {
            return Ok(error(403, "session_required"));
        };
        let current = match self
            .sessions
            .display_session(certificate, channel, id, None)
        {
            Some(Ok(update)) => match update.wait() {
                Ok(current) => current,
                Err(failure) => return Ok(error(409, failure.code())),
            },
            Some(Err(failure)) => return Ok(error(409, failure.code())),
            None => return Ok(error(403, "session_required")),
        };
        if let SessionAction::Unsupported(code) = action {
            return Ok(error(409, code));
        }
        if let SessionAction::StreamMode { key, .. }
        | SessionAction::PhysicalMode { key, .. }
        | SessionAction::VirtualMode { key, .. } = action
        {
            if key != displays::output_key(&self.identity.id, current.display) {
                return Ok(error(409, "outputs_changed"));
            }
        }
        let inventory = match self.capture_inventory() {
            Ok(inventory) => inventory,
            Err(_) => return Ok(error(503, "output_unavailable")),
        };
        let desktop_kind = |inventory: &Inventory, display| {
            if inventory.is_physical(display) {
                Some(DisplayKind::Physical)
            } else if inventory.contains(display)
                && self
                    .virtual_displays
                    .lock()
                    .unwrap()
                    .session_supports_resize(display, &session)
            {
                Some(DisplayKind::Virtual)
            } else {
                None
            }
        };
        let read_desktop =
            |display| display_modes::Inventory::read(self.sessions.capture_path(), display);
        let describe = |inventory: &Inventory, state: SessionDisplay| {
            let kind = desktop_kind(inventory, state.display)?;
            read_desktop(state.display).and_then(|modes| {
                let mode = modes.describe(hex::encode(displays::output_key(
                    &self.identity.id,
                    state.display,
                )))?;
                Some((kind, mode))
            })
        };
        let render =
            |inventory: &Inventory,
             state: SessionDisplay,
             desktop: Option<(DisplayKind, display_modes::CaptureDesktop)>| {
                let mut response = inventory.session_response(
                    &self.identity.id,
                    state.display,
                    state.width,
                    state.height,
                    state.fps,
                );
                if let Some((kind, mode)) = desktop {
                    if kind == DisplayKind::Virtual {
                        let mut settings = json!(mode);
                        settings["resizeStreamAllowed"] = json!(true);
                        response["virtualDesktop"] = settings;
                    } else {
                        response["captureDesktop"] = json!(mode);
                    }
                }
                self.add_virtual_session_fields(&mut response, inventory, state, &session);
                (200, response)
            };
        let resizing_desktop = match action {
            SessionAction::PhysicalMode { .. } => Some(DisplayKind::Physical),
            SessionAction::VirtualMode { .. } => Some(DisplayKind::Virtual),
            _ => None,
        };
        let (target, changing_mode, update) = match action {
            SessionAction::List => {
                return Ok(render(&inventory, current, describe(&inventory, current)));
            }
            SessionAction::Create { .. } | SessionAction::Disable(_) => {
                access.expire();
                let result = self
                    .change_virtual_session_display(action, &inventory, current, &session, &access);
                return Ok(match result {
                    Ok(after) => render(&after, current, describe(&after, current)),
                    Err((status, code)) => error(status, code),
                });
            }
            SessionAction::Capture(target) => {
                let Some(display) = inventory.capture_target(&self.identity.id, target) else {
                    return Ok(error(409, "outputs_changed"));
                };
                (
                    SessionDisplay { display, ..current },
                    false,
                    self.sessions
                        .display_session(certificate, channel, id, Some(display)),
                )
            }
            SessionAction::StreamMode {
                width, height, fps, ..
            } if inventory.contains(current.display) => {
                let target = SessionDisplay {
                    width,
                    height,
                    fps,
                    ..current
                };
                (
                    target,
                    true,
                    self.sessions.stream_mode(certificate, channel, id, target),
                )
            }
            SessionAction::StreamMode { .. } => {
                return Ok(error(409, "outputs_changed"));
            }
            SessionAction::PhysicalMode { width, height, fps, .. }
            | SessionAction::VirtualMode { width, height, fps, .. } => {
                if !inventory.contains(current.display) {
                    return Ok(error(409, "outputs_changed"));
                }
                let Some(kind) = desktop_kind(&inventory, current.display)
                    .filter(|kind| Some(*kind) == resizing_desktop)
                else {
                    return Ok(error(409, "output_protected"));
                };
                let Some(modes) = read_desktop(current.display) else {
                    return Ok(error(409, "output_protected"));
                };
                let Some(change) = modes.select(width, height, kind)
                    .filter(|change| fps.is_none_or(|fps| fps == change.target_fps())) else {
                    return Ok(error(409, "display_mode_unavailable"));
                };
                let target = SessionDisplay {
                    width,
                    height,
                    ..current
                };
                (
                    target,
                    true,
                    self.sessions
                        .desktop_mode(certificate, channel, id, change, width, height),
                )
            }
            SessionAction::Unsupported(code) => return Ok(error(409, code)),
        };
        let conflict = |failure: DisplaySwitchError| {
            let code = match (changing_mode, failure) {
                (true, DisplaySwitchError::InvalidMode | DisplaySwitchError::OutputUnavailable) => {
                    "display_mode_unavailable"
                }
                (true, DisplaySwitchError::Busy) => "outputs_changed",
                _ => failure.code(),
            };
            error(409, code)
        };
        let update = match update {
            Some(Ok(update)) => update,
            Some(Err(failure)) => return Ok(conflict(failure)),
            None => return Ok(error(403, "session_required")),
        };
        drop(access);
        let result = update.wait();
        let _access = self.access.lock().unwrap();
        if !self.admitted(certificate)?
            || (channel.route == ChannelRoute::Tunnel && !self.authority.route_enabled(channel))
            || !self
                .sessions
                .prepared_session_token(certificate, channel, id)
                .is_some_and(|current| Arc::ptr_eq(&session, &current))
        {
            return Ok(error(403, "session_required"));
        }
        let confirmed = match self
            .sessions
            .display_session(certificate, channel, id, None)
        {
            Some(Ok(update)) => update.wait(),
            Some(Err(failure)) => Err(failure),
            None => return Ok(error(403, "session_required")),
        };
        match (result, confirmed) {
            (Err(failure), _) | (_, Err(failure)) => Ok(conflict(failure)),
            (_, Ok(current))
                if current.display == target.display && (!changing_mode || current == target) =>
            {
                let desktop = describe(&inventory, current);
                if resizing_desktop.is_some()
                    && !desktop.as_ref().is_some_and(|(kind, desktop)| {
                        Some(*kind) == resizing_desktop
                            && desktop.current.width == target.width
                            && desktop.current.height == target.height
                    })
                {
                    return Ok(error(409, "outputs_changed"));
                }
                if resizing_desktop == Some(DisplayKind::Virtual) {
                    self.virtual_displays.lock().unwrap().record_session_size(
                        current.display,
                        &session,
                        target.width,
                        target.height,
                    );
                }
                Ok(render(&inventory, current, desktop))
            }
            _ => Ok(error(409, "outputs_changed")),
        }
    }

    fn add_virtual_session_fields(
        &self,
        response: &mut Value,
        inventory: &Inventory,
        current: SessionDisplay,
        session: &Arc<AtomicBool>,
    ) {
        let mut virtuals = self.virtual_displays.lock().unwrap();
        let (count, status) = virtuals.creation_capability(inventory.is_physical(current.display));
        let removable = virtuals
            .session_ids(session)
            .into_iter()
            .filter(|id| *id != current.display)
            .map(|id| hex::encode(displays::output_key(&self.identity.id, id)))
            .collect::<Vec<_>>();
        response["virtualCount"] = json!(count);
        response["createStatus"] = json!(status);
        if let Some(outputs) = response["outputs"].as_array_mut() {
            for output in outputs {
                let can_remove = output["key"]
                    .as_str()
                    .is_some_and(|key| removable.iter().any(|id| id == key));
                output["captureAllowed"] = json!(true);
                output["removeAllowed"] = json!(can_remove);
            }
        }
    }

    fn change_virtual_session_display(
        &self,
        action: SessionAction,
        before: &Inventory,
        current: SessionDisplay,
        session: &Arc<AtomicBool>,
        access: &AccessState,
    ) -> std::result::Result<Inventory, (u16, &'static str)> {
        const STALE: (u16, &str) = (409, "outputs_changed");
        const PROTECTED: (u16, &str) = (409, "output_protected");
        const INACTIVE: (u16, &str) = (403, "session_required");
        if session.load(Ordering::Acquire) {
            return Err(INACTIVE);
        }
        if !before.contains(current.display) || self.sessions.display_change_in_progress() {
            return Err(STALE);
        }
        let before_virtual: Vec<_> = before.virtual_ids().collect();
        let (added, removed) = match action {
            SessionAction::Create { expected_count } => {
                let mut virtuals = self.virtual_displays.lock().unwrap();
                let (count, status) =
                    virtuals.creation_capability(before.is_physical(current.display));
                if count != Some(expected_count) || before_virtual.len() != expected_count {
                    return Err(if status == "unsupported" {
                        (409, "output_unavailable")
                    } else {
                        STALE
                    });
                }
                let id = virtuals
                    .create_session(current.width, current.height, current.fps, session.clone())
                    .map_err(|_| (409, "creation_unconfirmed"))?;
                if before.contains(id) {
                    let _ = virtuals.remove(id);
                    return Err((409, "creation_unconfirmed"));
                }
                (Some(id), None)
            }
            SessionAction::Disable(key) => {
                let id = before
                    .capture_target(&self.identity.id, displays::CaptureTarget::Output(key))
                    .ok_or(STALE)?;
                if self.sessions.display_in_use(id)
                    || access
                        .pending_display
                        .as_ref()
                        .is_some_and(|lease| lease.display == id)
                {
                    return Err(PROTECTED);
                }
                let mut virtuals = self.virtual_displays.lock().unwrap();
                if !virtuals.session_ids(session).contains(&id) {
                    return Err(PROTECTED);
                }
                virtuals.remove(id).map_err(|_| STALE)?;
                (None, Some(id))
            }
            _ => unreachable!("validated virtual display action"),
        };
        let until = Instant::now() + Duration::from_millis(1500);
        while !session.load(Ordering::Acquire) && Instant::now() < until {
            if let Ok(after) = self.capture_inventory() {
                let virtual_ids: Vec<_> = after.virtual_ids().collect();
                if after.contains(current.display)
                    && added.is_none_or(|id| virtual_ids.contains(&id))
                    && removed.is_none_or(|id| !after.contains(id))
                    && before_virtual
                        .iter()
                        .all(|&id| removed == Some(id) || virtual_ids.contains(&id))
                {
                    if session.load(Ordering::Acquire) {
                        break;
                    }
                    return Ok(after);
                }
            }
            thread::sleep(Duration::from_millis(50));
        }
        if let Some(id) = added {
            let _ = self.virtual_displays.lock().unwrap().remove(id);
        }
        Err(if session.load(Ordering::Acquire) {
            INACTIVE
        } else if added.is_some() {
            (409, "creation_unconfirmed")
        } else {
            STALE
        })
    }

    fn file_pair(
        &self,
        request: &CompanionRequest,
        channel: Channel,
        certificate: &[u8],
        access: &AccessState,
    ) -> (u16, Value) {
        let Some(files) = self.ready_file_transfers() else {
            return (403, json!({"error": "pairing_unavailable"}));
        };
        let (address, port) = match channel.route {
            ChannelRoute::Lan => (Some(channel.remote), files.port),
            ChannelRoute::Tunnel if access.live_file_tunnels(channel.owner).next().is_some() => {
                (None, transfer::PORT)
            }
            _ => return (403, json!({"error": "pairing_unavailable"})),
        };
        let Ok(request) = serde_json::from_slice::<PairRequest>(&request.body) else {
            return (400, json!({"error": "invalid_request"}));
        };
        if request.transport.as_deref() != Some(transfer_peers::TRANSPORT) {
            return (409, json!({"error": "transfer_update_required"}));
        }
        let receiver_port = address.and(request.receiver_port);
        let tunnel_directory = (channel.route == ChannelRoute::Tunnel)
            .then_some(request.receiver_port)
            .flatten()
            .map(|_| request.directory_v1);
        match files.peers.bind(certificate, request, address) {
            Ok(Some(token)) => {
                if let Some(enabled) = tunnel_directory {
                    let mut routes = access.live_file_tunnels(channel.owner);
                    if let Some(route) = routes.next().filter(|_| routes.next().is_none()) {
                        route.directory_v1.store(enabled, Ordering::Release);
                    }
                }
                let mut reply = json!({"status": "ready", "token": token.as_str(), "port": port, "transport": transfer_peers::TRANSPORT, "directoryV1": true});
                if let Some(receiver_port) = receiver_port {
                    reply["receiverPort"] = json!(receiver_port);
                }
                (200, reply)
            }
            Ok(None) => (400, json!({"error": "invalid_request"})),
            Err(_) => (503, json!({"error": "pairing_failed"})),
        }
    }

    fn request(
        &self,
        stream: &mut (impl Read + Write),
        local: HostAddress,
        remote: HostAddress,
        owner: Option<&[u8]>,
        deadline: Instant,
    ) -> Result<()> {
        let mut header = Vec::with_capacity(1024);
        let mut buffer = [0; 2048];
        while !header.windows(4).any(|bytes| bytes == b"\r\n\r\n") {
            ensure!(
                Instant::now() < deadline && header.len() < REQUEST_LIMIT,
                "HTTP request limit"
            );
            let size = stream.read(&mut buffer)?;
            ensure!(size != 0, "HTTP peer closed");
            header.extend_from_slice(&buffer[..size]);
        }
        let body_offset = header
            .windows(4)
            .position(|bytes| bytes == b"\r\n\r\n")
            .map(|pos| pos + 4)
            .context("missing HTTP header terminator")?;
        let (method_is_post, path_owned, content_length) = {
            let mut fields = [httparse::EMPTY_HEADER; 48];
            let mut request = httparse::Request::new(&mut fields);
            ensure!(
                request.parse(&header)?.is_complete(),
                "expected complete HTTP request"
            );
            let target = request.path.context("missing path")?;
            let (p, _) = target.split_once('?').unwrap_or((target, ""));
            ensure!(
                request.method == Some("GET")
                    || (request.method == Some("POST") && p == "/piulink/auto-unlock"),
                "expected GET request"
            );
            let content_length = request
                .headers
                .iter()
                .find(|h| h.name.eq_ignore_ascii_case("content-length"))
                .and_then(|h| std::str::from_utf8(h.value).ok())
                .and_then(|s| s.trim().parse::<usize>().ok());
            (
                request.method == Some("POST"),
                target.to_owned(),
                content_length,
            )
        };
        let (path, query) = path_owned.split_once('?').unwrap_or((&path_owned, ""));
        let mut args = Query::new();
        for (key, value) in form_urlencoded::parse(query.as_bytes()) {
            ensure!(
                args.insert(key.to_ascii_lowercase(), value.into_owned())
                    .is_none(),
                "duplicate query field"
            );
        }
        let paired = owner.filter(|cert| self.admitted(cert).unwrap_or(false));
        let (code, body) = match (path, paired) {
            ("/piulink/auto-unlock", Some(cert)) if method_is_post => {
                let admitted = {
                    let _access = self.access.lock().unwrap();
                    self.admitted(cert)?
                };
                if !admitted {
                    header.fill(0);
                    buffer.fill(0);
                    (403, String::new())
                } else {
                    const MAX_UNLOCK_BODY: usize = 1024;
                    let total_len = content_length.unwrap_or(0);
                    if total_len == 0 || total_len > MAX_UNLOCK_BODY {
                        header.fill(0);
                        buffer.fill(0);
                        (400, "<auto_unlock>invalid</auto_unlock>".into())
                    } else {
                        let mut raw_body = Zeroizing::new(Vec::with_capacity(total_len));
                        let already = &header[body_offset..];
                        let take_now = already.len().min(total_len);
                        raw_body.extend_from_slice(&already[..take_now]);
                        if raw_body.len() < total_len {
                            let start = raw_body.len();
                            raw_body.resize(total_len, 0);
                            stream.read_exact(&mut raw_body[start..])?;
                        }
                        header.fill(0);
                        buffer.fill(0);
                        #[derive(Deserialize)]
                        struct AutoUnlockBody {
                            credential: String,
                        }
                        match serde_json::from_slice::<AutoUnlockBody>(&raw_body) {
                            Ok(payload) if crate::auto_unlock::valid_credential(&payload.credential) => {
                                let outcome =
                                    crate::auto_unlock::trigger(Zeroizing::new(payload.credential));
                                (200, format!("<auto_unlock>{}</auto_unlock>", outcome.as_str()))
                            }
                            _ => (400, "<auto_unlock>invalid</auto_unlock>".into()),
                        }
                    }
                }
            }
            ("/piulink/auto-unlock", None) if method_is_post => {
                header.fill(0);
                buffer.fill(0);
                (403, String::new())
            }
            ("/serverinfo", paired) => {
                let _access = self.access.lock().unwrap();
                let paired = args.contains_key("uniqueid")
                    && paired.is_some_and(|cert| self.admitted(cert).unwrap_or(false));
                (200, self.server_info(local, remote, paired))
            }
            ("/pair", None) => (403, "<paired>0</paired>".into()),
            ("/pair", Some(_)) if args.get("phrase").is_some_and(|v| v == "pairchallenge") => {
                (200, "<paired>1</paired>".into())
            }
            ("/applist", Some(cert)) => {
                let _access = self.access.lock().unwrap();
                if self.admitted(cert)? {
                    (200, self.application_list())
                } else {
                    (403, String::new())
                }
            }
            ("/appasset", Some(cert)) => {
                let admitted = {
                    let _access = self.access.lock().unwrap();
                    self.admitted(cert)?
                };
                if admitted {
                    let id = args.get("appid").and_then(|id| id.parse::<i32>().ok());
                    let cover = id
                        .filter(|id| *id != crate::applications::DESKTOP)
                        .and_then(|id| {
                            self.catalog
                                .cover(id, self.sessions.capture_path())
                                .ok()
                                .flatten()
                        });
                    let _access = self.access.lock().unwrap();
                    if !self.admitted(cert)? {
                        (403, String::new())
                    } else if id == Some(crate::applications::DESKTOP) {
                        return reply(stream, "image/png", DESKTOP_ART);
                    } else if let Some(cover) = cover {
                        return reply(stream, "image/png", &cover);
                    } else {
                        (404, String::new())
                    }
                } else {
                    (403, String::new())
                }
            }
            ("/launch" | "/resume", Some(cert)) => {
                self.launch(cert, local, remote, args, path == "/resume")?
            }
            ("/cancel", Some(cert)) => {
                let _access = self.access.lock().unwrap();
                let cancelled = self.admitted(cert)? && self.sessions.cancel(cert);
                (
                    if cancelled { 200 } else { 403 },
                    format!("<cancel>{}</cancel>", u8::from(cancelled)),
                )
            }
            ("/applist" | "/appasset" | "/launch" | "/resume" | "/cancel", None) => {
                (403, String::new())
            }
            _ => (404, String::new()),
        };
        let xml = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?><root status_code=\"{code}\">{body}</root>"
        );
        reply(stream, "text/xml; charset=utf-8", xml.as_bytes())?;
        if code == 200 && path == "/pair" && paired.is_some() {
            println!("Client pairing verified: {}", network::address_text(remote));
        }
        Ok(())
    }

    fn admitted(&self, certificate: &[u8]) -> Result<bool> {
        if !self.authorization_open() {
            return Ok(false);
        }
        self.identity
            .authorized_for_mode(certificate, self.authority.enabled())
    }

    fn authorization_open(&self) -> bool {
        !self.stopped.load(Ordering::Acquire) && !self.revocation_pending.load(Ordering::Acquire)
    }

    fn application_list(&self) -> String {
        let hdr = u8::from(self.sessions.codecs().hevc >= 3);
        let applications = self.catalog.list().unwrap_or_else(|error| {
            eprintln!("Published applications unavailable: {error}");
            vec![Application::desktop()]
        });
        applications
            .iter()
            .map(|app| {
                format!(
            "<App><IsHdrSupported>{hdr}</IsHdrSupported><AppTitle>{}</AppTitle><ID>{}</ID></App>",
            escape(&app.name), app.id,
        )
            })
            .collect()
    }

    fn launch(
        &self,
        cert: &[u8],
        local: HostAddress,
        remote: HostAddress,
        args: Query,
        resume: bool,
    ) -> Result<(u16, String)> {
        let tag = if resume { "resume" } else { "gamesession" };
        let rejection = |status| (status, format!("<{tag}>0</{tag}>"));
        let mut access = self.access.lock().unwrap();
        if !self.admitted(cert)? {
            return Ok(rejection(403));
        }
        let protected = self.authority.enabled();
        let prepared_request = args.get("piulinkprepared").map(String::as_str);
        let mut channel = observed_channel(cert, local, remote, Protocol::GameStreamTls);
        // The dedicated companion relay proves authorization. GameStream still
        // arrives on its standard port and must present that exact bound lease.
        if access.is_tunnel_launch(prepared_request, channel) {
            channel.route = ChannelRoute::Tunnel;
        }
        if protected
            && (!self.authority.route_enabled(channel)
                || prepared_request.is_none_or(str::is_empty))
        {
            return Ok(rejection(403));
        }
        let id = if resume {
            self.sessions.resume_application(cert)
        } else {
            args.get("appid").and_then(|id| id.parse::<i32>().ok())
        };
        let Some(id) = id else {
            return Ok(rejection(404));
        };
        let application = match self.catalog.application(id) {
            Ok(Some(application)) => application,
            Ok(None) => return Ok(rejection(404)),
            Err(error) => {
                eprintln!("Published applications unavailable: {error}");
                return Ok(rejection(503));
            }
        };
        let Some(preparation) = access.launch_display(prepared_request, channel, protected) else {
            return Ok(rejection(403));
        };
        let application = if resume {
            LaunchApplication::Resume(id)
        } else {
            LaunchApplication::Open(application)
        };
        match self
            .sessions
            .launch(cert, local, remote, args, application, preparation)
        {
            Ok(port) => Ok((
                200,
                format!(
                    "<sessionUrl0>rtspenc://{}</sessionUrl0><{tag}>1</{tag}>",
                    network::rtsp_authority(local, port),
                ),
            )),
            Err(error) => {
                eprintln!("Start stream: {error}");
                Ok(rejection(503))
            }
        }
    }

    fn server_info(&self, local: HostAddress, remote: HostAddress, paired: bool) -> String {
        let app = self.sessions.current_application().unwrap_or(0);
        let codecs = self.sessions.codecs();
        let mac = paired
            .then(|| enrollment_transport::wake_mac(local.ip(), remote.ip()))
            .flatten();
        let state = if app == 0 {
            "SUNSHINE_SERVER_FREE"
        } else {
            "SUNSHINE_SERVER_BUSY"
        };
        let paired_tags = if paired {
            format!(
                "<PiuLinkLocked>{}</PiuLinkLocked><PiuLinkGamepadModes>{}</PiuLinkGamepadModes>",
                u8::from(crate::auto_unlock::can_auto_unlock()),
                if crate::gamepad_native::authorized() { "auto" } else { "none" }
            )
        } else {
            String::new()
        };
        format!(
            concat!(
                "<hostname>{}</hostname><uniqueid>{}</uniqueid>",
                "<appversion>7.1.431.-1</appversion><GfeVersion>3.23.0.74</GfeVersion>",
                "<HttpsPort>{}</HttpsPort><ExternalPort>{}</ExternalPort><PiuLinkCompanionPort>{}</PiuLinkCompanionPort>",
                "<LocalIP>{}</LocalIP><PiuLinkDeviceAccess>{}</PiuLinkDeviceAccess><mac>{}</mac>",
                "<PiuLinkSessionClipboard>{}</PiuLinkSessionClipboard>",
                "<PairStatus>{}</PairStatus><currentgame>{}</currentgame>",
                "<state>{}</state><ServerCodecModeSupport>{}</ServerCodecModeSupport><MaxLumaPixelsHEVC>{}</MaxLumaPixelsHEVC>{}"
            ),
            escape(&self.name),
            escape(&self.identity.id),
            self.port - 5,
            self.port,
            self.companion_port,
            local.advertised_ipv4(),
            u8::from(self.authority.enabled()),
            mac.as_deref().unwrap_or("00:00:00:00:00:00"),
            u8::from(self.clipboard.is_some()),
            u8::from(paired),
            app,
            state,
            codecs.flags(),
            codecs.max_hevc_luma(),
            paired_tags
        )
    }
}

fn active_invitation<'a>(
    access: &'a mut AccessState,
    value: &str,
) -> Result<&'a mut ActiveInvitation> {
    ensure!(valid_command_id(value), "Invalid invitation ID");
    let id = Uuid::parse_str(value)?;
    access
        .invitation
        .as_mut()
        .filter(|invite| invite.id == id)
        .context("Invitation is no longer active")
}

fn invitations_expiry() -> Result<u64> {
    Ok((SystemTime::now() + INVITATION_LIFETIME)
        .duration_since(UNIX_EPOCH)?
        .as_secs())
}

fn command_payload<'a>(line: &'a str, command: &str, request: &str) -> &'a str {
    // The command and request were taken from the first two whitespace tokens.
    line.trim_ascii_start()[command.len()..].trim_ascii_start()[request.len()..].trim_ascii()
}

fn file_send_reply(request: Uuid, result: std::result::Result<(), &'static str>) {
    let reply = match result {
        Ok(()) => json!({"ok": true}),
        Err(error) => json!({"ok": false, "error": error}),
    };
    println!("File send reply {request} {reply}");
}

fn handshake(
    mut socket: TcpStream,
    settings: Arc<ServerConfig>,
    deadline: Instant,
) -> Result<StreamOwned<ServerConnection, TcpStream>> {
    let mut connection = ServerConnection::new(settings)?;
    while connection.is_handshaking() {
        let remaining = deadline.saturating_duration_since(Instant::now());
        ensure!(!remaining.is_zero(), "TLS handshake timed out");
        socket.set_read_timeout(Some(remaining.min(Duration::from_secs(2))))?;
        connection.complete_io(&mut socket)?;
    }
    Ok(StreamOwned::new(connection, socket))
}

fn peer_certificate(stream: &StreamOwned<ServerConnection, TcpStream>) -> Result<Vec<u8>> {
    let certificate = stream
        .conn
        .peer_certificates()
        .and_then(|certs| certs.first())
        .context("client certificate required")?;
    Ok(certificate.as_ref().to_vec())
}

fn certificate_pem(certificate: &[u8]) -> String {
    let encoded = BASE64.encode(certificate);
    let mut pem = String::from("-----BEGIN CERTIFICATE-----\n");
    for line in encoded.as_bytes().chunks(64) {
        pem.push_str(std::str::from_utf8(line).expect("base64 is ASCII"));
        pem.push('\n');
    }
    pem.push_str("-----END CERTIFICATE-----\n");
    pem
}

struct DeadlineReader<'a> {
    stream: &'a mut StreamOwned<ServerConnection, TcpStream>,
    deadline: Instant,
}

impl Read for DeadlineReader<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.stream
            .sock
            .set_read_timeout(Some(remaining.min(Duration::from_secs(2))))?;
        self.stream.read(buffer)
    }
}

struct CompanionRequest {
    method: String,
    path: String,
    body: Zeroizing<Vec<u8>>,
    microphone_session: Option<Uuid>,
}

struct RequestRejection {
    status: u16,
    code: &'static str,
}

fn read_companion_request(
    stream: &mut impl Read,
    deadline: Instant,
) -> std::result::Result<CompanionRequest, RequestRejection> {
    let bad_request = || RequestRejection {
        status: 400,
        code: "invalid_request",
    };
    let mut wire = Zeroizing::new(Vec::with_capacity(1024));
    let mut buffer = Zeroizing::new([0; 1024]);
    let mut search = 0;
    let head_end = loop {
        if let Some(end) = wire[search..]
            .windows(4)
            .position(|bytes| bytes == b"\r\n\r\n")
        {
            break search + end + 4;
        }
        search = wire.len().saturating_sub(3);
        let left = COMPANION_HEADER_LIMIT - wire.len();
        if left == 0 {
            return Err(RequestRejection {
                status: 431,
                code: "headers_too_large",
            });
        }
        let capacity = left.min(buffer.len());
        let count = read_companion_bytes(stream, &mut buffer[..capacity], deadline)?;
        wire.extend_from_slice(&buffer[..count]);
    };

    let mut fields = [httparse::EMPTY_HEADER; 48];
    let mut request = httparse::Request::new(&mut fields);
    if !request
        .parse(&wire[..head_end])
        .map_err(|_| bad_request())?
        .is_complete()
    {
        return Err(bad_request());
    }
    let method = request.method.ok_or_else(bad_request)?.to_owned();
    let path = request.path.ok_or_else(bad_request)?.to_owned();
    if method == "GET" && path == MICROPHONE_PATH {
        let microphone_session =
            parse_microphone_upgrade(request.version, request.headers, wire.len() == head_end)
                .ok_or(RequestRejection {
                    status: 400,
                    code: "invalid_microphone_request",
                })?;
        return Ok(CompanionRequest {
            method,
            path,
            body: Zeroizing::new(Vec::new()),
            microphone_session: Some(microphone_session),
        });
    }
    let mut content_length = None;
    for header in request.headers {
        if header.name.eq_ignore_ascii_case("Transfer-Encoding") {
            return Err(bad_request());
        }
        if header.name.eq_ignore_ascii_case("Content-Length") {
            if content_length.is_some() {
                return Err(bad_request());
            }
            let value = std::str::from_utf8(header.value)
                .map_err(|_| bad_request())?
                .trim();
            if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(bad_request());
            }
            content_length = Some(value.parse::<usize>().map_err(|_| bad_request())?);
        }
    }
    let clipboard_post = method == "POST" && path == clipboard::PATH;
    if method == "POST" {
        let limit = match path.as_str() {
            INPUT_STATUS_PATH => Some(INPUT_STATUS_BODY_LIMIT),
            displays::SESSION_PATH => Some(displays::SESSION_BODY_LIMIT),
            _ => None,
        };
        if limit.is_some_and(|max| !content_length.is_some_and(|size| (2..=max).contains(&size))) {
            return Err(bad_request());
        }
    }
    if clipboard_post
        && !content_length.is_some_and(|size| (2..=clipboard::MAX_JSON).contains(&size))
    {
        return Err(RequestRejection {
            status: 400,
            code: "invalid_clipboard",
        });
    }
    if method == "POST" && content_length.is_none() {
        return Err(RequestRejection {
            status: 411,
            code: "content_length_required",
        });
    }
    let length = content_length.unwrap_or(0);
    if !clipboard_post && length > COMPANION_BODY_LIMIT {
        return Err(RequestRejection {
            status: 413,
            code: "body_too_large",
        });
    }
    let mut body = Zeroizing::new(wire.split_off(head_end));
    if body.len() > length || (method != "POST" && length != 0) {
        return Err(bad_request());
    }
    while body.len() < length {
        let capacity = (length - body.len()).min(buffer.len());
        let count = read_companion_bytes(stream, &mut buffer[..capacity], deadline)?;
        body.extend_from_slice(&buffer[..count]);
    }
    Ok(CompanionRequest {
        method,
        path,
        body,
        microphone_session: None,
    })
}

fn parse_microphone_upgrade(
    version: Option<u8>,
    headers: &[httparse::Header<'_>],
    no_body: bool,
) -> Option<Uuid> {
    if version != Some(1) || !no_body {
        return None;
    }
    let matching = |name: &'static str| {
        headers
            .iter()
            .filter(move |header| header.name.eq_ignore_ascii_case(name))
            .map(|header| header.value)
    };
    let is_unique = |name| {
        let mut values = matching(name);
        let value = values.next()?;
        values.next().is_none().then_some(value)
    };
    let mut length = matching("Content-Length");
    if matching("Transfer-Encoding").next().is_some()
        || length.next().is_some_and(|size| size != b"0")
        || length.next().is_some()
        || is_unique("Upgrade")? != MICROPHONE_UPGRADE.as_bytes()
        || !is_unique("Connection")?.eq_ignore_ascii_case(b"Upgrade")
    {
        return None;
    }
    let session = std::str::from_utf8(is_unique("X-PiuLink-Session")?).ok()?;
    (session.len() == 36)
        .then(|| Uuid::parse_str(session).ok())
        .flatten()
}

fn microphone_upgrade(stream: &mut impl Write, name: &str) -> io::Result<()> {
    let input = BASE64.encode(name.as_bytes());
    write!(
        stream,
        "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: {MICROPHONE_UPGRADE}\r\nX-PiuLink-Input: {input}\r\n\r\n"
    )?;
    stream.flush()
}

fn read_companion_bytes(
    stream: &mut impl Read,
    buffer: &mut [u8],
    deadline: Instant,
) -> std::result::Result<usize, RequestRejection> {
    let timed_out = || RequestRejection {
        status: 408,
        code: "request_timeout",
    };
    if Instant::now() >= deadline {
        return Err(timed_out());
    }
    match stream.read(buffer) {
        Ok(count) if count != 0 => Ok(count),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
            ) =>
        {
            Err(timed_out())
        }
        _ => Err(RequestRejection {
            status: 400,
            code: "invalid_request",
        }),
    }
}

fn companion_reply(
    stream: &mut impl Write,
    status: u16,
    response: Value,
    allow: Option<&str>,
) -> Result<()> {
    let reason = match status {
        200 => "OK",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        409 => "Conflict",
        411 => "Length Required",
        413 => "Content Too Large",
        431 => "Request Header Fields Too Large",
        503 => "Service Unavailable",
        _ => "Bad Request",
    };
    let body = Zeroizing::new(serde_json::to_vec(&response)?);
    write!(
        stream,
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n",
        body.len()
    )?;
    if let Some(method) = allow {
        write!(stream, "Allow: {method}\r\n")?;
    }
    stream.write_all(b"\r\n")?;
    stream.write_all(&body)?;
    stream.flush()?;
    Ok(())
}

fn valid_command_id(value: &str) -> bool {
    value.len() == 36 && Uuid::parse_str(value).is_ok()
}

fn input_access_result(
    request: bool,
    preflight: impl FnOnce() -> bool,
    prompt: impl FnOnce() -> bool,
) -> Value {
    let allowed = preflight() || (request && prompt());
    json!({"ok": true, "allowed": allowed})
}

fn reply_input_access(request: &str, prompt: bool) {
    let reply = input_access_result(prompt, Input::has_access, Input::request_access);
    println!("Input access reply {request} {reply}");
}

fn request_input_access(request: &str) {
    if INPUT_ACCESS_PROMPT.swap(true, Ordering::AcqRel) {
        reply_input_access(request, false);
        return;
    }
    let id = request.to_owned();
    if thread::Builder::new()
        .name("piulink-input-permission".into())
        .spawn(move || {
            struct PendingPrompt;
            impl Drop for PendingPrompt {
                fn drop(&mut self) {
                    INPUT_ACCESS_PROMPT.store(false, Ordering::Release);
                }
            }
            let _pending = PendingPrompt;
            reply_input_access(&id, true);
        })
        .is_err()
    {
        INPUT_ACCESS_PROMPT.store(false, Ordering::Release);
        println!(
            "Input access reply {request} {}",
            json!({"ok": false, "allowed": false, "error": "Could not request input access"})
        );
    }
}

fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn reply(out: &mut impl Write, content: &str, body: &[u8]) -> Result<()> {
    write!(out, "HTTP/1.1 200 OK\r\nContent-Type: {content}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len())?;
    out.write_all(body)?;
    out.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn microphone_requires_the_windows_upgrade_and_single_exact_session_header() {
        let session = Uuid::new_v4();
        let headers = format!("Upgrade: {MICROPHONE_UPGRADE}\r\nConnection: UpGrAdE\r\nX-PiuLink-Session: {session}\r\n");
        let deadline = Instant::now() + Duration::from_secs(1);
        let request = |version: &str, headers: &str, body: &str| {
            let request = format!("GET {MICROPHONE_PATH} HTTP/{version}\r\n{headers}\r\n{body}");
            read_companion_request(&mut request.as_bytes(), deadline)
        };
        let parsed = request("1.1", &headers, "").ok().unwrap();
        assert_eq!(parsed.microphone_session, Some(session));
        assert!(parsed.body.is_empty());
        assert_eq!(
            request("1.1", &format!("{headers}Content-Length: 0\r\n"), "")
                .ok()
                .unwrap()
                .microphone_session,
            Some(session),
        );
        for (version, headers, body) in [
            ("1.0", headers.clone(), ""),
            ("1.1", headers.replace(MICROPHONE_UPGRADE, "unknown"), ""),
            ("1.1", headers.replace("UpGrAdE", "keep-alive, Upgrade"), ""),
            (
                "1.1",
                headers.replace(&session.to_string(), &session.simple().to_string()),
                "",
            ),
            (
                "1.1",
                format!("{headers}X-PiuLink-Session: {session}\r\n"),
                "",
            ),
            (
                "1.1",
                format!("{headers}Upgrade: {MICROPHONE_UPGRADE}\r\n"),
                "",
            ),
            (
                "1.1",
                format!("{headers}Transfer-Encoding: chunked\r\n"),
                "",
            ),
            (
                "1.1",
                format!("{headers}Content-Length: 0\r\nContent-Length: 0\r\n"),
                "",
            ),
            ("1.1", headers, "early PCM"),
        ] {
            let rejection = request(version, &headers, body).err().unwrap();
            assert_eq!(
                (rejection.status, rejection.code),
                (400, "invalid_microphone_request")
            );
        }
        let mut reply = Vec::new();
        microphone_upgrade(&mut reply, "测试").unwrap();
        assert_eq!(
            reply,
            format!("HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: {MICROPHONE_UPGRADE}\r\nX-PiuLink-Input: 5rWL6K+V\r\n\r\n").as_bytes(),
        );
    }

    #[test]
    fn microphone_claim_stays_exclusive_until_its_transport_closes() {
        let device = RemoteMicrophone {
            helper: PathBuf::new(),
            uid: "test".into(),
            name: "Virtual input fixture".into(),
            default_input_route: None,
            claimed: AtomicBool::new(false),
            active: AtomicBool::new(false),
            use_probe: Mutex::new(None),
        };
        let connection = device.claim().unwrap();
        assert!(device.claim().is_none());
        device.active.store(true, Ordering::Release);
        assert!(device.claim().is_none());
        assert!(device.active.load(Ordering::Acquire));
        drop(connection);
        assert!(!device.active.load(Ordering::Acquire));
        assert!(device.claim().is_some());
    }

    #[test]
    fn microphone_tls_upgrade_accepts_pcm_only_for_the_live_owner_and_closes_after_revocation() {
        let fixture = tempfile::tempdir().unwrap();
        let certificate_config = fixture.path().join("fixture.cnf");
        fs::write(
            &certificate_config,
            concat!(
                "[req]\ndistinguished_name=subject\nx509_extensions=extensions\n",
                "[subject]\n[extensions]\nbasicConstraints=critical,CA:FALSE\n",
                "keyUsage=critical,digitalSignature,keyEncipherment\n",
                "extendedKeyUsage=serverAuth,clientAuth\nsubjectAltName=DNS:localhost\n",
            ),
        )
        .unwrap();
        let make_profile = |name: &str| {
            let path = fixture.path().join(name);
            fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
            assert!(Command::new("/usr/bin/openssl")
                .args([
                    "req",
                    "-new",
                    "-x509",
                    "-newkey",
                    "rsa:2048",
                    "-nodes",
                    "-days",
                    "1",
                    "-subj",
                    "/CN=localhost",
                    "-config"
                ])
                .arg(&certificate_config)
                .arg("-out")
                .arg(path.join("host.pem"))
                .arg("-keyout")
                .arg(path.join("host-key.pem"))
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .unwrap()
                .success());
            path
        };
        let host_profile = make_profile("host");
        let client_profile = make_profile("client");
        let client_pem = fs::read(client_profile.join("host.pem")).unwrap();
        let client_cert = crate::identity::certificate(&client_pem).unwrap();
        let identity = Identity::open(&host_profile).unwrap();
        let server_cert = crate::identity::certificate(&identity.public_pem).unwrap();
        identity
            .authorize_named(
                std::str::from_utf8(&client_pem).unwrap(),
                "Microphone fixture",
            )
            .unwrap();

        let helper = fixture.path().join("fake-microphone");
        fs::write(&helper, concat!(
            "#!/bin/sh\ncase \"$1\" in\n",
            "--list) printf '%s\\n' '[{\"id\":\"BlackHole2ch_UID\",\"name\":\"Fixture loopback\"}]' ;;\n",
            "--in-use) printf 'true\\n' ;;\n",
            "--device) [ \"$2\" = BlackHole2ch_UID ] && [ \"$3\" = --default-input-route ] || exit 1;\n",
            "  : > \"${0%/*}/helper-started\"; printf 'READY\\n';\n",
            "  /bin/dd bs=640 count=1 of=\"${0%/*}/frames\" 2>/dev/null;\n",
            "  [ \"$(/usr/bin/wc -c < \"${0%/*}/frames\")\" -eq 640 ] || exit 0;\n",
            "  : > \"$4\"; /bin/cat >/dev/null; /bin/rm -- \"$4\"; : > \"${0%/*}/restored\" ;;\n",
            "*) exit 1 ;;\nesac\n",
        )).unwrap();
        fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
        let mut host = fixture_host(identity, &host_profile);
        let uid = microphone::SUPPORTED_UID;
        host.microphone = Some(RemoteMicrophone {
            name: microphone::device(&helper, uid).unwrap().unwrap(),
            helper,
            uid: uid.into(),
            default_input_route: Some(host_profile.join(microphone::ROUTE_JOURNAL)),
            claimed: AtomicBool::new(false),
            active: AtomicBool::new(false),
            use_probe: Mutex::new(None),
        });
        let host = Arc::new(host);
        let route = host_profile.join(microphone::ROUTE_JOURNAL);
        let address = network::loopback_v4();
        let channel = observed_channel(client_cert.as_ref(), address, address, Protocol::Companion);
        let session = Uuid::new_v4();

        let mut roots = rustls::RootCertStore::empty();
        roots.add(server_cert).unwrap();
        let pem = fs::read(client_profile.join("host-key.pem")).unwrap();
        let key = rustls_pemfile::private_key(&mut pem.as_slice())
            .unwrap()
            .unwrap();
        let client = Arc::new(
            rustls::ClientConfig::builder()
                .with_root_certificates(roots)
                .with_client_auth_cert(vec![client_cert.clone()], key)
                .unwrap(),
        );
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let endpoint = listener.local_addr().unwrap();
        let request = |id| {
            let socket = TcpStream::connect(endpoint).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            socket
                .set_write_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut stream = StreamOwned::new(
                rustls::ClientConnection::new(client.clone(), "localhost".try_into().unwrap())
                    .unwrap(),
                socket,
            );
            write!(stream, "GET {MICROPHONE_PATH} HTTP/1.1\r\nConnection: Upgrade\r\nUpgrade: {MICROPHONE_UPGRADE}\r\nX-PiuLink-Session: {id}\r\n\r\n").unwrap();
            stream.flush().unwrap();
            let mut response = io::BufReader::new(stream);
            let mut headers = String::new();
            loop {
                let start = headers.len();
                assert!(response.read_line(&mut headers).unwrap() != 0);
                if &headers[start..] == "\r\n" {
                    break;
                }
            }
            (headers, response)
        };

        let drained = crate::session::tests::start_prepared_fixture(
            &host.sessions,
            client_cert.as_ref(),
            Preparation {
                request: session,
                channel,
                display: 12,
            },
        );
        let state = host.microphone_status();
        assert_eq!(
            state,
            json!({"ok":true,"enabled":true,"deviceId":uid,"deviceName":"Fixture loopback","active":false})
        );
        let use_status = CompanionRequest {
            method: "POST".into(),
            path: INPUT_STATUS_PATH.into(),
            microphone_session: None,
            body: Zeroizing::new(
                serde_json::to_vec(
                    &json!({"sessionId":session.to_string(),"action":"virtualMicrophoneUse"}),
                )
                .unwrap(),
            ),
        };
        assert_eq!(
            host.companion_response(&use_status, channel, client_cert.as_ref())
                .unwrap(),
            (200, json!({"supported":true, "active":true}))
        );
        let server_host = host.clone();
        let server = thread::spawn(move || {
            for _ in 0..2 {
                let (socket, _) = listener.accept().unwrap();
                server_host.serve(socket, Protocol::Companion).unwrap();
            }
        });
        let (denied, mut stale) = request(Uuid::new_v4());
        assert!(denied.starts_with("HTTP/1.1 403 Forbidden"));
        let mut denial = String::new();
        stale.read_to_string(&mut denial).unwrap();
        assert_eq!(denial, r#"{"error":"microphone_session_inactive"}"#);
        assert!(!fixture.path().join("helper-started").exists());
        assert!(!route.exists());

        let (accepted, mut active) = request(session);
        assert!(accepted.starts_with("HTTP/1.1 101 Switching Protocols"));
        assert!(accepted.contains(&format!(
            "X-PiuLink-Input: {}\r\n",
            BASE64.encode("Fixture loopback")
        )));
        assert!(fixture.path().join("helper-started").exists());
        assert!(
            !route.exists(),
            "an authorized upgrade without PCM does not route input"
        );
        let frame = [0x65; microphone::FRAME_BYTES];
        active.get_mut().write_all(&frame).unwrap();
        active.get_mut().flush().unwrap();
        let mut acknowledgement = [0; 1];
        active.read_exact(&mut acknowledgement).unwrap();
        assert_eq!(acknowledgement, [1]);
        assert_eq!(host.microphone_status()["active"], true);
        let until = Instant::now() + Duration::from_secs(1);
        while !route.exists() && Instant::now() < until {
            thread::sleep(Duration::from_millis(5));
        }
        assert!(
            route.exists(),
            "authorized PCM reached the optional route helper"
        );

        let paired = host.paired_devices().unwrap();
        host.change_client(paired_clients::Change::Enable(
            paired[0]["id"].as_str().unwrap(),
            false,
        ))
        .unwrap();
        assert_eq!(drained.recv_timeout(Duration::from_secs(1)), Ok(()));
        assert_eq!(active.read(&mut acknowledgement).unwrap(), 0);
        server.join().unwrap();
        assert_eq!(host.microphone_status()["active"], false);
        assert!(!route.exists());
        assert!(fixture.path().join("restored").exists());
        assert_eq!(fs::read(fixture.path().join("frames")).unwrap(), frame);
    }

    #[test]
    fn input_status_parses_windows_actions_and_bounds_its_body() {
        let session = Uuid::new_v4();
        for action in [
            "textFocus",
            "viewportPointer",
            "viewportCaret",
            "virtualMicrophoneUse",
        ] {
            let body = json!({"sessionId":session.to_string(),"action":action}).to_string();
            assert_eq!(
                InputStatusRequest::parse(body.as_bytes()).map(|(id, _)| id),
                Some(session)
            );
        }
        for body in [
            json!({"sessionId":session.simple().to_string(),"action":"textFocus"}),
            json!({"sessionId":session.to_string(),"action":"inject"}),
            json!({"sessionId":session.to_string(),"action":true}),
            json!({"action":"textFocus"}),
        ] {
            assert!(InputStatusRequest::parse(&serde_json::to_vec(&body).unwrap()).is_none());
        }
        let deadline = Instant::now() + Duration::from_secs(1);
        for size in [
            "".to_owned(),
            "Content-Length: 1\r\n".to_owned(),
            "Content-Length: 513\r\n".to_owned(),
        ] {
            let request = format!("POST {INPUT_STATUS_PATH} HTTP/1.1\r\n{size}\r\n");
            let rejection = read_companion_request(&mut request.as_bytes(), deadline)
                .err()
                .unwrap();
            assert_eq!((rejection.status, rejection.code), (400, "invalid_request"));
        }
    }

    #[test]
    fn session_display_http_requires_a_bounded_content_length() {
        let deadline = Instant::now() + Duration::from_secs(1);
        for header in ["", "Content-Length: 1\r\n", "Content-Length: 1025\r\n"] {
            let wire = format!("POST {} HTTP/1.1\r\n{header}\r\n", displays::SESSION_PATH);
            let error = read_companion_request(&mut wire.as_bytes(), deadline)
                .err()
                .unwrap();
            assert_eq!((error.status, error.code), (400, "invalid_request"));
        }
        let body = format!(r#"{{"sessionId":"{}","action":"list"}}"#, Uuid::new_v4());
        let wire = format!(
            "POST {} HTTP/1.1\r\nContent-Length: {}\r\n\r\n{body}",
            displays::SESSION_PATH,
            body.len()
        );
        let request = match read_companion_request(&mut wire.as_bytes(), deadline) {
            Ok(request) => request,
            Err(error) => panic!("valid session-display request rejected: {}", error.code),
        };
        assert_eq!(request.path, displays::SESSION_PATH);
        assert_eq!(request.body.as_slice(), body.as_bytes());
    }

    #[test]
    fn display_lease_binds_owner_ip_nonce_and_expires_once() {
        let address: HostAddress = "127.0.0.1".parse().unwrap();
        let other_address: HostAddress = "127.0.0.2".parse().unwrap();
        let channel = Channel {
            owner: [5; 32],
            local: address,
            remote: address,
            route: ChannelRoute::Lan,
        };
        let other_owner = Channel {
            owner: [6; 32],
            ..channel
        };
        let other_remote = Channel {
            remote: other_address,
            ..channel
        };
        let other_local = Channel {
            local: other_address,
            ..channel
        };
        let request = Uuid::new_v4();
        let unrelated_request = Uuid::new_v4();
        let mut access = AccessState::default();

        assert!(access.can_prepare(request, channel, 12));
        access.prepare(request, channel, 12);
        let expiry = access.pending_display.as_ref().unwrap().expires;
        assert!(access.can_prepare(request, channel, 12));
        access.prepare(request, channel, 12);
        assert_eq!(access.pending_display.as_ref().unwrap().expires, expiry);
        assert_eq!(access.launch_display(None, channel, false), None);
        assert_eq!(access.launch_display(Some(""), channel, false), None);
        assert_eq!(access.launch_display(None, other_owner, false), Some(None));
        assert_eq!(access.launch_display(None, other_remote, false), Some(None));
        assert_eq!(access.launch_display(None, other_owner, true), None);
        assert_eq!(access.launch_display(None, other_local, false), None);
        assert!(!access.can_prepare(request, channel, 13));
        assert!(!access.can_prepare(unrelated_request, other_owner, 13));
        assert!(!access.abort(request, other_owner));
        assert_eq!(access.consume(request, other_remote), None);
        assert_eq!(access.consume(request, other_local), None);
        assert_eq!(access.consume(unrelated_request, channel), None);
        assert_eq!(
            access.launch_display(Some(&request.to_string()), channel, true),
            Some(Some(Preparation {
                request,
                channel,
                display: 12
            }))
        );
        assert_eq!(access.consume(request, channel), None);
        assert!(access.abort(request, channel));

        assert!(access.can_prepare(request, channel, 12));
        access.prepare(request, channel, 12);
        access.pending_display.as_mut().unwrap().expires = Instant::now();
        assert_eq!(access.consume(request, channel), None);
        assert!(access.can_prepare(unrelated_request, other_owner, 13));
        access.prepare(unrelated_request, other_owner, 13);
        assert!(access.abort(unrelated_request, other_owner));
        assert!(access.pending_display.is_none());
    }

    #[test]
    fn tunnel_preparation_requires_exact_launch_lease_and_cannot_be_reused() {
        let address = network::loopback_v4();
        let lan = observed_channel(b"certificate", address, address, Protocol::GameStreamTls);
        let tunnel = observed_channel(b"certificate", address, address, Protocol::TunnelCompanion);
        assert_ne!(lan.route, tunnel.route);
        assert_eq!(tunnel.route, ChannelRoute::Tunnel);
        let request = Uuid::new_v4();
        let request_text = request.to_string();
        let mut access = AccessState::default();
        access.prepare(request, tunnel, 12);
        assert!(!access.abort(request, lan));
        assert!(!access.is_tunnel_launch(Some(&Uuid::new_v4().to_string()), lan));
        assert!(!access.is_tunnel_launch(
            Some(&request_text),
            Channel {
                owner: [0; 32],
                ..lan
            }
        ));
        assert!(access.is_tunnel_launch(Some(&request_text), lan));
        assert_eq!(access.launch_display(Some(&request_text), lan, true), None);
        assert_eq!(
            access.launch_display(Some(&request_text), tunnel, true),
            Some(Some(Preparation {
                request,
                channel: tunnel,
                display: 12
            }))
        );
        assert_eq!(
            access.launch_display(Some(&request_text), tunnel, true),
            None
        );

        access.prepare(request, tunnel, 12);
        access.close_tunnel();
        assert!(!access.is_tunnel_launch(Some(&request_text), lan));
        assert_eq!(
            access.launch_display(Some(&request_text), tunnel, true),
            None
        );
    }

    #[test]
    fn companion_request_parser_bounds_and_rejects_ambiguous_framing() {
        let request = b"POST /v1/displays/select HTTP/1.1\r\nContent-Length: 2\r\n\r\n{}";
        let deadline = Instant::now() + Duration::from_secs(1);
        let decoded = read_companion_request(&mut &request[..], deadline)
            .ok()
            .unwrap();
        assert_eq!(decoded.method, "POST");
        assert_eq!(decoded.path, "/v1/displays/select");
        assert_eq!(decoded.body.as_slice(), b"{}");

        for (request, status) in [
            (b"POST /v1/displays/lease HTTP/1.1\r\n\r\n".as_slice(), 411),
            (b"POST /v1/displays/lease HTTP/1.1\r\nContent-Length: 4097\r\n\r\n", 413),
            (b"POST /v1/displays/lease HTTP/1.1\r\nContent-Length: 2\r\nContent-Length: 2\r\n\r\n{}", 400),
            (b"POST /v1/displays/lease HTTP/1.1\r\nTransfer-Encoding: chunked\r\nContent-Length: 2\r\n\r\n{}", 400),
            (b"POST /v1/displays/lease HTTP/1.1\r\nContent-Length: 2\r\n\r\n{}more", 400),
        ] {
            assert_eq!(read_companion_request(&mut &request[..], deadline).err().unwrap().status, status);
        }
        assert_eq!(
            read_companion_request(&mut &[b'A'; COMPANION_HEADER_LIMIT][..], deadline)
                .err()
                .unwrap()
                .status,
            431
        );
    }

    #[test]
    fn input_access_observes_live_state_and_prompts_only_on_explicit_request() {
        use std::cell::Cell;

        let allowed = Cell::new(false);
        let preflight = || allowed.get();
        let unexpected_prompt = || panic!("Status must not display the permission prompt");
        assert_eq!(
            input_access_result(false, preflight, unexpected_prompt),
            json!({"ok": true, "allowed": false}),
        );
        assert_eq!(
            input_access_result(true, preflight, || {
                // The system can open Settings before the owner actually enables access.
                false
            }),
            json!({"ok": true, "allowed": false}),
        );
        allowed.set(true);
        assert_eq!(
            input_access_result(false, preflight, unexpected_prompt),
            json!({"ok": true, "allowed": true}),
        );
        assert_eq!(
            input_access_result(true, preflight, unexpected_prompt),
            json!({"ok": true, "allowed": true}),
        );
    }

    #[test]
    fn clipboard_http_allows_its_extended_body_limit_without_widening_other_routes() {
        let deadline = Instant::now() + Duration::from_secs(1);
        let body = format!(
            r#"{{"sessionId":"{}","sequence":9,"text":"{}"}}"#,
            Uuid::new_v4(),
            "字".repeat(32_768)
        );
        let request = format!(
            "POST {} HTTP/1.1\r\nContent-Length: {}\r\n\r\n{body}",
            clipboard::PATH,
            body.len(),
        );
        let decoded = read_companion_request(&mut request.as_bytes(), deadline)
            .ok()
            .unwrap();
        assert!(clipboard::Request::parse(&decoded.body).is_some());
        let oversized = format!(
            "POST {} HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
            clipboard::PATH,
            clipboard::MAX_JSON + 1
        );
        assert_eq!(
            read_companion_request(&mut oversized.as_bytes(), deadline)
                .err()
                .unwrap()
                .code,
            "invalid_clipboard",
        );
        let selection = format!(
            "POST /v1/displays/select HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        assert_eq!(
            read_companion_request(&mut selection.as_bytes(), deadline)
                .err()
                .unwrap()
                .status,
            413
        );
    }

    #[test]
    fn device_access_only_reveals_the_password_on_explicit_request() {
        let directory = tempfile::tempdir().unwrap();
        let profile = directory.path().join("host");
        let host = fixture_host(prepare_profile(&profile).unwrap(), &profile);
        let password = Uuid::new_v4().to_string();
        let set = json!({"enabled": true, "password": password}).to_string();
        let verify = json!({"password": password}).to_string();
        for (command, payload) in [
            ("device-access-set", set.as_str()),
            ("device-access", ""),
            ("device-access-verify-password", verify.as_str()),
        ] {
            let result = host.device_access_command(command, payload).unwrap();
            assert!(result.get("currentPassword").is_none());
            assert_eq!(result["hasPassword"], true);
        }
        assert!(host.device_access_command("device-access-reveal-password", "extra").is_err());
        let result = host.device_access_command("device-access-reveal-password", "").unwrap();
        assert!(result["currentPassword"].as_str() == Some(&password));
        drop(host);
        fs::remove_file(profile.join("device-access.secret")).unwrap();
        let host = fixture_host(prepare_profile(&profile).unwrap(), &profile);
        assert!(host.device_access_command("device-access-reveal-password", "").unwrap()["currentPassword"].is_null());
    }

    fn fixture_host(identity: Identity, profile: &Path) -> Host {
        Host {
            authority: Authority::open(
                profile,
                &enrollment_transport::host_spki(&identity).unwrap(),
            )
            .unwrap(),
            enrollment_tls: enrollment_transport::tls(&identity).unwrap(),
            identity,
            catalog: Catalog::new(profile),
            access: Mutex::new(AccessState::default()),
            sessions: Sessions::new(PathBuf::new(), 47989, CodecSupport::AVC_ONLY, None),
            guardian_path: profile.join("session-guardian.json"),
            clipboard: None,
            microphone: None,
            virtual_displays: Arc::new(Mutex::new(VirtualDisplays::new(Path::new(""), false))),
            files: Some({
                let files =
                    FileTransfers::open(profile, transfer::PORT, profile.join("inbox")).unwrap();
                files.ready.store(true, Ordering::Release);
                files
            }),
            name: "Test host".into(),
            bind: network::loopback_v4(),
            port: LEGACY_GAMESTREAM_PORT,
            companion_port: COMPANION_PORT,
            connections: AtomicUsize::new(0),
            access_connections: AtomicUsize::new(0),
            local_display_switch: AtomicBool::new(false),
            revocation_pending: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
        }
    }

    #[test]
    fn revoke_remembered_trust_keeps_the_pinned_client_and_clears_its_prepared_access() {
        let directory = tempfile::tempdir().unwrap();
        let profile = directory.path().join("host");
        let identity = prepare_profile(&profile).unwrap();
        let client = prepare_profile(&directory.path().join("fixture-client")).unwrap();
        let certificate = crate::identity::certificate(&client.public_pem).unwrap();
        let owner = certificate_owner(certificate.as_ref());
        let fingerprint = "AB".repeat(32);
        // Materialize a remembered signing-key binding in a disposable profile.
        let authority = Authority::open(
            &profile,
            &enrollment_transport::host_spki(&identity).unwrap(),
        )
        .unwrap();
        authority.configure(true, None).unwrap();
        let state_path = profile.join("device-access.json");
        let mut state: Value = serde_json::from_slice(&fs::read(&state_path).unwrap()).unwrap();
        state["devices"] = json!([{
            "key": fingerprint,
            "certificate": owner,
            "name": "Fixture client",
            "trusted": true
        }]);
        fs::write(state_path, serde_json::to_vec(&state).unwrap()).unwrap();

        let host = fixture_host(identity, &profile);
        host.identity
            .authorize_device_access(
                std::str::from_utf8(&client.public_pem).unwrap(),
                "Fixture client",
            )
            .unwrap();
        let loopback = network::loopback_v4();
        let channel = observed_channel(
            certificate.as_ref(),
            loopback,
            loopback,
            Protocol::Companion,
        );
        let request = Uuid::new_v4();
        let (sender, receiver) = mpsc::sync_channel(1);
        {
            let mut access = host.access.lock().unwrap();
            access.prepare(request, channel, 7);
            access.approval = Some(PendingApproval {
                id: Uuid::new_v4(),
                owner,
                can_trust: true,
                sender: Some(sender),
            });
        }
        assert_eq!(
            host.device_access_command("device-access", "").unwrap()["trustedDevices"],
            json!([{"fingerprint": fingerprint, "name": "Fixture client"}]),
        );
        let updated = host
            .device_access_command("device-access-revoke-trust", &fingerprint)
            .unwrap();
        assert_eq!(updated["trustedDevices"], json!([]));
        assert_eq!(updated["enabled"], true);
        assert!(host.admitted(certificate.as_ref()).unwrap());
        assert_eq!(host.paired_devices().unwrap().len(), 1);
        assert!(host.access.lock().unwrap().pending_display.is_none());
        assert!(matches!(
            receiver.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ));
        let launch = Query::from([
            ("appid".into(), "1".into()),
            ("piulinkprepared".into(), request.to_string()),
        ]);
        assert_eq!(
            host.launch(certificate.as_ref(), loopback, loopback, launch, false)
                .unwrap()
                .0,
            403
        );
    }

    #[test]
    fn unpair_all_clears_both_pairing_modes_and_active_access() {
        let directory = tempfile::tempdir().unwrap();
        let profile = directory.path().join("host");
        let host = fixture_host(prepare_profile(&profile).unwrap(), &profile);
        let legacy = prepare_profile(&directory.path().join("legacy")).unwrap();
        let protected = prepare_profile(&directory.path().join("protected")).unwrap();
        host.identity
            .authorize_named(std::str::from_utf8(&legacy.public_pem).unwrap(), "Legacy")
            .unwrap();
        host.identity
            .authorize_device_access(
                std::str::from_utf8(&protected.public_pem).unwrap(),
                "Protected",
            )
            .unwrap();
        host.authority.configure(true, None).unwrap();
        host.authority
            .mint_invitation(Ipv4Addr::LOCALHOST.into())
            .unwrap();

        let protected_cert = crate::identity::certificate(&protected.public_pem).unwrap();
        let address = network::loopback_v4();
        let channel = observed_channel(
            protected_cert.as_ref(),
            address,
            address,
            Protocol::Companion,
        );
        let request = Uuid::new_v4();
        host.access.lock().unwrap().prepare(request, channel, 12);
        let ended = crate::session::tests::start_prepared_fixture(
            &host.sessions,
            protected_cert.as_ref(),
            Preparation {
                request,
                channel,
                display: 12,
            },
        );
        let files = host.files.as_ref().unwrap();
        let pair: PairRequest = serde_json::from_value(json!({"deviceId":"fixture-peer"})).unwrap();
        let token = files
            .peers
            .bind(protected_cert.as_ref(), pair, None)
            .unwrap()
            .unwrap();
        let canceled = Arc::new(AtomicBool::new(false));
        files.jobs.lock().unwrap().insert(request, canceled.clone());

        assert!(host
            .device_command("unpair-all", ["extra"].into_iter())
            .is_err());
        assert_eq!(host.paired_devices().unwrap().len(), 2);
        assert!(host
            .device_command("unpair-all", std::iter::empty())
            .unwrap()
            .is_empty());
        assert!(host.paired_devices().unwrap().is_empty());
        assert!(host.authority.enabled());
        assert!(!host.authority.invitation_active());
        assert!(host.access.lock().unwrap().pending_display.is_none());
        assert!(canceled.load(Ordering::Acquire));
        assert_eq!(ended.recv_timeout(Duration::from_secs(1)), Ok(()));
        assert!(!files
            .peers
            .validate(protected_cert.as_ref(), "fixture-peer", token.as_str()));
        assert!(TransferPeers::open(&profile).unwrap().list().is_empty());
        assert!(!profile.join(BULK_UNPAIR_MARKER).exists());
        assert!(host
            .device_command("unpair-all", std::iter::empty())
            .unwrap()
            .is_empty());
    }

    #[test]
    fn interrupted_unpair_all_denies_existing_peers_and_recovers_before_startup() {
        let directory = tempfile::tempdir().unwrap();
        let profile = directory.path().join("host");
        let host = fixture_host(prepare_profile(&profile).unwrap(), &profile);
        let client = prepare_profile(&directory.path().join("client")).unwrap();
        host.identity
            .authorize_named(std::str::from_utf8(&client.public_pem).unwrap(), "Client")
            .unwrap();
        let cert = crate::identity::certificate(&client.public_pem).unwrap();
        let peers = &host.files.as_ref().unwrap().peers;
        let pair: PairRequest = serde_json::from_value(json!({"deviceId":"fixture-peer"})).unwrap();
        peers.bind(cert.as_ref(), pair, None).unwrap().unwrap();

        let registry = profile.join("file-transfer-peers.json");
        let saved = profile.join("saved-registry");
        fs::rename(&registry, &saved).unwrap();
        fs::create_dir(&registry).unwrap();
        assert_eq!(
            host.revoke_all_clients().unwrap_err().to_string(),
            BULK_UNPAIR_PENDING
        );
        assert!(profile.join(BULK_UNPAIR_MARKER).is_file());
        assert_eq!(host.paired_devices().unwrap().len(), 1);
        assert!(!host.admitted(cert.as_ref()).unwrap());
        assert!(!host.transfer_authorized(cert.as_ref()));
        drop(host);

        fs::remove_dir(&registry).unwrap();
        fs::rename(&saved, &registry).unwrap();
        let identity = prepare_profile(&profile).unwrap();
        let authority = Authority::open(
            &profile,
            &enrollment_transport::host_spki(&identity).unwrap(),
        )
        .unwrap();
        recover_bulk_unpair(&profile, &identity, &authority).unwrap();
        assert!(!identity.authorized_for_mode(cert.as_ref(), true).unwrap());
        assert!(!identity.authorized_for_mode(cert.as_ref(), false).unwrap());
        assert!(TransferPeers::open(&profile).unwrap().list().is_empty());
        assert!(!profile.join(BULK_UNPAIR_MARKER).exists());
    }

    #[test]
    #[ignore = "requires a private LAN interface with TCP 48012 and 48013 free"]
    fn paired_lan_receiver_fallback_port_gets_the_file_and_acknowledges_it() {
        let address = *enrollment_transport::invitation_addresses(Ipv4Addr::UNSPECIFIED.into())
            .first()
            .expect("private LAN address");
        let _occupied = TcpListener::bind((address, transfer::PORT)).unwrap();
        let root = tempfile::tempdir().unwrap();
        let host_profile = root.path().join("host");
        let receiver_profile = root.path().join("receiver");
        let host = fixture_host(prepare_profile(&host_profile).unwrap(), &host_profile);
        let receiver = Arc::new(prepare_profile(&receiver_profile).unwrap());
        host.identity
            .authorize_named(
                std::str::from_utf8(&receiver.public_pem).unwrap(),
                "Windows fixture",
            )
            .unwrap();
        receiver
            .authorize_named(
                std::str::from_utf8(&host.identity.public_pem).unwrap(),
                "Mac fixture",
            )
            .unwrap();
        let receiver_cert = crate::identity::certificate(&receiver.public_pem).unwrap();
        let host_cert = crate::identity::certificate(&host.identity.public_pem).unwrap();
        let source = SocketAddr::from((address, 0)).into();
        let channel = observed_channel(receiver_cert.as_ref(), source, source, Protocol::Companion);
        let device = "windows-fixture";
        let request = CompanionRequest {
            method: "POST".into(),
            path: transfer_peers::PAIR_PATH.into(),
            body: Zeroizing::new(
                serde_json::to_vec(
                    &json!({"deviceId":device,"transport":"tls-v2","receiverPort":48013}),
                )
                .unwrap(),
            ),
            microphone_session: None,
        };
        let (status, reply) = host
            .companion_response(&request, channel, receiver_cert.as_ref())
            .unwrap();
        assert_eq!(status, 200);
        assert_eq!(reply["receiverPort"], 48013);
        assert_eq!(reply["port"], 48012);
        let token = reply["token"].as_str().unwrap().to_owned();
        let peer = host
            .ready_file_transfers()
            .unwrap()
            .peers
            .get(&hex::encode(channel.owner))
            .unwrap();
        let inbox = receiver_profile.join("inbox");
        let accepted_certificate = host_cert.clone();
        let listener = Receiver::start(
            SocketAddr::from((address, 48013)),
            inbox.clone(),
            move || receiver.tls(),
            move |cert, id, presented| {
                cert == accepted_certificate.as_ref() && id == device && presented == token
            },
        )
        .unwrap();
        let targets: Vec<_> = peer.lan_addresses().map(SendEndpoint::lan).collect();
        let path = root.path().join("fixture.txt");
        let contents = b"paired alternate port receipt";
        fs::write(&path, contents).unwrap();
        transfer::send_file(
            &path,
            SendTarget {
                endpoints: &targets,
                fingerprint: channel.owner,
                device_id: device,
                token: &peer.token,
            },
            &TransferIdentity::load(&host_profile).unwrap(),
            |cert| host.transfer_authorized(cert),
            &AtomicBool::new(false),
            |_, _| {},
        )
        .unwrap();
        assert_eq!(fs::read(inbox.join("fixture.txt")).unwrap(), contents);
        drop(listener);
    }

    #[test]
    fn file_tunnel_scopes_both_directions_to_the_live_offer_and_paired_certificate() {
        let root = tempfile::tempdir().unwrap();
        let host_profile = root.path().join("host");
        let first_profile = root.path().join("first-phone");
        let second_profile = root.path().join("second-phone");
        let identity = prepare_profile(&host_profile).unwrap();
        let host_cert = crate::identity::certificate(&identity.public_pem).unwrap();
        let host_owner = certificate_owner(host_cert.as_ref());
        let first = prepare_profile(&first_profile).unwrap();
        let second = prepare_profile(&second_profile).unwrap();
        first
            .authorize_named(std::str::from_utf8(&identity.public_pem).unwrap(), "Host")
            .unwrap();
        let host = Arc::new(fixture_host(identity, &host_profile));
        host.authority.configure(true, None).unwrap();
        let invite = Uuid::new_v4();
        host.authority.mint_tunnel_invitation().unwrap();
        host.access.lock().unwrap().invitation = Some(ActiveInvitation {
            id: invite,
            address: None,
            expires_at_unix_seconds: invitations_expiry().unwrap(),
        });
        let first_cert = crate::identity::certificate(&first.public_pem).unwrap();
        let first_owner = certificate_owner(first_cert.as_ref());
        let second_cert = crate::identity::certificate(&second.public_pem).unwrap();
        let second_owner = certificate_owner(second_cert.as_ref());
        let first_route = Uuid::new_v4();
        let second_route = Uuid::new_v4();
        let command = |name: &str, owner: [u8; 32], route: Uuid, port: Option<u16>| {
            let mut payload = json!({
                "inviteId": invite.to_string(),
                "routeId": route.to_string(),
                "peerFingerprint": hex::encode(owner),
            });
            if let Some(port) = port {
                payload["port"] = json!(port);
            }
            host.file_tunnel_command(name, &payload.to_string())
        };
        let first_port = command("file-tunnel-open", first_owner, first_route, None)
            .unwrap()
            .unwrap();
        let second_port = command("file-tunnel-open", second_owner, second_route, None)
            .unwrap()
            .unwrap();
        assert_ne!(first_port, second_port);
        assert_ne!(first_port, transfer::PORT);
        let pair = CompanionRequest {
            method: "POST".into(),
            path: transfer_peers::PAIR_PATH.into(),
            body: Zeroizing::new(
                br#"{"deviceId":"phone-fixture","deviceName":"Phone","transport":"tls-v2","receiverPort":48013,"directoryV1":true}"#
                    .to_vec(),
            ),
            microphone_session: None,
        };
        let channel = |cert| {
            observed_channel(
                cert,
                network::loopback_v4(),
                network::loopback_v4(),
                Protocol::TunnelCompanion,
            )
        };
        assert_eq!(
            host.companion_response(&pair, channel(first_cert.as_ref()), first_cert.as_ref())
                .unwrap()
                .0,
            403
        );

        let first_transfer = TransferIdentity::load(&first_profile).unwrap();
        let inbound = root.path().join("inbound.txt");
        fs::write(&inbound, b"over a private ingress").unwrap();
        let upload = |port, token: &str| {
            let endpoints = [SendEndpoint::lan(SocketAddr::from((
                Ipv4Addr::LOCALHOST,
                port,
            )))];
            transfer::send_file(
                &inbound,
                SendTarget {
                    endpoints: &endpoints,
                    fingerprint: host_owner,
                    device_id: "phone-fixture",
                    token,
                },
                &first_transfer,
                |cert| cert == host_cert.as_ref(),
                &AtomicBool::new(false),
                |_, _| {},
            )
        };
        assert!(upload(first_port, &"X".repeat(44)).is_err());
        for peer in [&first, &second] {
            host.identity
                .authorize_device_access(
                    &String::from_utf8(peer.public_pem.clone()).unwrap(),
                    "Phone",
                )
                .unwrap();
        }
        let (status, pairing) = host
            .companion_response(&pair, channel(first_cert.as_ref()), first_cert.as_ref())
            .unwrap();
        assert_eq!(status, 200);
        assert_eq!(pairing["port"], transfer::PORT);
        assert_eq!(pairing["directoryV1"], true);
        assert!(pairing.get("receiverPort").is_none());
        {
            let access = host.access.lock().unwrap();
            assert!(access.file_tunnels[&first_route]
                .directory_v1
                .load(Ordering::Acquire));
            assert!(!access.file_tunnels[&second_route]
                .directory_v1
                .load(Ordering::Acquire));
        }
        let token = pairing["token"].as_str().unwrap();
        let files = host.ready_file_transfers().unwrap();
        assert!(files
            .peers
            .get(&hex::encode(first_owner))
            .unwrap()
            .lan_addresses()
            .next()
            .is_none());
        assert!(
            upload(second_port, token).is_err(),
            "other offer accepted the first cert"
        );
        assert!(
            upload(first_port, &"X".repeat(44)).is_err(),
            "wrong token was accepted"
        );
        upload(first_port, token).unwrap();
        assert_eq!(
            fs::read(files.inbox.join("inbound.txt")).unwrap(),
            b"over a private ingress"
        );

        let phone_inbox = root.path().join("phone-inbox");
        let reverse_token = token.to_owned();
        let reverse = Receiver::start(
            SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
            phone_inbox.clone(),
            move || first.tls(),
            move |cert, id, token| {
                certificate_owner(cert) == host_owner
                    && id == "phone-fixture"
                    && token == reverse_token
            },
        )
        .unwrap();
        let reverse_port = reverse.local_addr().port();
        assert_eq!(
            command(
                "file-tunnel-register",
                first_owner,
                first_route,
                Some(first_port)
            ),
            Err("route_conflict")
        );
        assert_eq!(
            command(
                "file-tunnel-register",
                second_owner,
                first_route,
                Some(reverse_port)
            ),
            Err("route_inactive")
        );
        command(
            "file-tunnel-register",
            first_owner,
            first_route,
            Some(reverse_port),
        )
        .unwrap();
        command("file-tunnel-remove", second_owner, first_route, None).unwrap();
        let outbound = root.path().join("outbound.txt");
        fs::write(&outbound, b"over a paired reverse route").unwrap();
        let args = json!({ "peerId": hex::encode(first_owner), "path": outbound });
        let job = Uuid::new_v4();
        host.start_file_send(job, &args.to_string()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(4);
        while files.jobs.lock().unwrap().contains_key(&job) {
            assert!(Instant::now() < deadline, "reverse transfer timeout");
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            fs::read(phone_inbox.join("outbound.txt")).unwrap(),
            b"over a paired reverse route"
        );

        let folder = root.path().join("outbound-folder");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("nested.txt"), b"folder over the reverse route").unwrap();
        let args = json!({ "peerId": hex::encode(first_owner), "path": folder, "directory": true });
        let job = Uuid::new_v4();
        host.start_file_send(job, &args.to_string()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(4);
        while files.jobs.lock().unwrap().contains_key(&job) {
            assert!(
                Instant::now() < deadline,
                "reverse directory transfer timeout"
            );
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            fs::read(phone_inbox.join("outbound-folder/nested.txt")).unwrap(),
            b"folder over the reverse route"
        );

        let closed = host.access.lock().unwrap().file_tunnels[&first_route]
            .receiver
            .stop_token();
        command("file-tunnel-remove", first_owner, first_route, None).unwrap();
        assert!(closed.load(Ordering::Acquire));
        assert!(TcpStream::connect((Ipv4Addr::LOCALHOST, first_port)).is_err());
        assert_eq!(
            host.start_file_send(Uuid::new_v4(), &args.to_string()),
            Err("directory_unsupported")
        );
        assert_eq!(
            host.companion_response(&pair, channel(first_cert.as_ref()), first_cert.as_ref())
                .unwrap()
                .0,
            403
        );
        assert!(host
            .access
            .lock()
            .unwrap()
            .file_tunnels
            .contains_key(&second_route));
        host.invitation_command("invite-revoke", &invite.to_string())
            .unwrap();
        host.reap_file_tunnels();
        assert!(host.access.lock().unwrap().file_tunnels.is_empty());
        assert!(TcpStream::connect((Ipv4Addr::LOCALHOST, second_port)).is_err());
        assert_eq!(
            command("file-tunnel-open", first_owner, Uuid::new_v4(), None),
            Err("invitation_inactive")
        );
    }

    #[test]
    fn live_stream_mode_requires_current_output_session_and_supported_mac_limits() {
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().join("profile");
        let identity = prepare_profile(&profile).unwrap();
        let peer = prepare_profile(&root.path().join("peer")).unwrap();
        identity
            .authorize_named(
                std::str::from_utf8(&peer.public_pem).unwrap(),
                "Mode fixture",
            )
            .unwrap();
        let peer = crate::identity::certificate(&peer.public_pem).unwrap();
        let mut host = fixture_host(identity, &profile);
        let capture = root.path().join("capture-fixture");
        fs::write(&capture, "#!/bin/sh\nprintf '%s\\n' '[{\"id\":12,\"width\":1920,\"height\":1080,\"main\":true}]'\n").unwrap();
        fs::set_permissions(&capture, fs::Permissions::from_mode(0o700)).unwrap();
        host.sessions = Sessions::new(
            capture,
            DEFAULT_GAMESTREAM_PORT,
            CodecSupport::AVC_ONLY,
            None,
        );
        let session = Uuid::new_v4();
        let address = network::loopback_v4();
        let channel = observed_channel(peer.as_ref(), address, address, Protocol::Companion);
        let drained = crate::session::tests::start_prepared_fixture(
            &host.sessions,
            peer.as_ref(),
            Preparation {
                request: session,
                channel,
                display: 12,
            },
        );
        let post = |body: Value, route| {
            let request = CompanionRequest {
                method: "POST".into(),
                path: displays::SESSION_PATH.into(),
                microphone_session: None,
                body: Zeroizing::new(serde_json::to_vec(&body).unwrap()),
            };
            host.companion_response(&request, route, peer.as_ref())
                .unwrap()
        };
        let (status, listing) = post(
            json!({"sessionId":session.to_string(),"action":"list"}),
            channel,
        );
        assert_eq!(status, 200);
        assert_eq!(listing["captureDesktop"], Value::Null);
        assert_eq!(listing["virtualDesktop"], Value::Null);
        let key = listing["outputs"][0]["key"].as_str().unwrap();
        assert_eq!(
            key,
            hex::encode(displays::output_key(&host.identity.id, 12))
        );
        let mode = |lease: Uuid, key: &str, width, fps| json!({"sessionId":lease.to_string(),"action":"stream-mode","key":key,"width":width,"height":1080,"fps":fps});
        for (command, route, status, error) in [
            (
                mode(session, "macos:12", 1920, 60),
                channel,
                400,
                "invalid_request",
            ),
            (
                mode(Uuid::new_v4(), key, 1920, 60),
                channel,
                403,
                "session_required",
            ),
            (
                mode(session, key, 1920, 60),
                Channel {
                    remote: "127.0.0.2".parse().unwrap(),
                    ..channel
                },
                403,
                "session_required",
            ),
            (
                mode(
                    session,
                    &hex::encode(displays::output_key(&host.identity.id, 13)),
                    1920,
                    60,
                ),
                channel,
                409,
                "outputs_changed",
            ),
            (
                mode(session, key, 8192, 60),
                channel,
                409,
                "display_mode_unavailable",
            ),
            (
                mode(session, key, 1920, 241),
                channel,
                400,
                "invalid_request",
            ),
        ] {
            assert_eq!(post(command, route), (status, json!({"error":error})));
        }
        host.sessions.shutdown();
        assert_eq!(drained.try_recv(), Ok(()));
    }

    #[test]
    fn owner_virtual_commands_refuse_removing_a_prepared_or_streaming_display() {
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().join("profile");
        let mut host = fixture_host(prepare_profile(&profile).unwrap(), &profile);
        host.virtual_displays = Arc::new(Mutex::new(crate::virtual_displays::tests::fixture(
            root.path(),
            true,
        )));
        let list = || host.virtual_display_command("virtual-list", std::iter::empty());
        assert_eq!(list(), json!({"ok":true,"available":true,"reason":null,"displays":[]}));
        let created =
            host.virtual_display_command("virtual-create", ["1280", "720", "60"].into_iter());
        assert_eq!(
            created,
            json!({"ok":true,"available":true,"reason":null,"displays":[{"id":1280,"width":1280,"height":720,"fps":60}]})
        );
        let request = Uuid::new_v4();
        let address = network::loopback_v4();
        let owner = b"virtual fixture";
        let channel = observed_channel(owner, address, address, Protocol::Companion);
        host.access.lock().unwrap().prepare(request, channel, 1280);
        let remove = || host.virtual_display_command("virtual-remove", ["1280"].into_iter());
        assert_eq!(remove()["error"], "display_in_use");
        let preparation = host
            .access
            .lock()
            .unwrap()
            .consume(request, channel)
            .unwrap();
        let drained =
            crate::session::tests::start_prepared_fixture(&host.sessions, owner, preparation);
        assert_eq!(remove()["error"], "display_in_use");
        host.sessions.shutdown();
        assert_eq!(drained.try_recv(), Ok(()));
        assert_eq!(remove(), json!({"ok":true,"available":true,"reason":null,"displays":[]}));
        assert!(root.path().join("released-1280").exists());
    }

    #[test]
    fn disabling_a_device_preserves_its_id_but_revokes_tls_trust_until_enabled() {
        let directory = tempfile::tempdir().unwrap();
        let host_profile = directory.path().join("host");
        let identity = prepare_profile(&host_profile).unwrap();
        let client = prepare_profile(&directory.path().join("client")).unwrap();
        let client_pem = std::str::from_utf8(&client.public_pem).unwrap();
        let client_cert = crate::identity::certificate(&client.public_pem).unwrap();
        identity.authorize_named(client_pem, "Test device").unwrap();
        let mut host = fixture_host(identity, &host_profile);
        assert_eq!(
            host.microphone_status(),
            json!({
                "ok":true,"enabled":false,"deviceId":null,"deviceName":null,"active":false
            })
        );
        let address = network::loopback_v4();
        let channel = observed_channel(client_cert.as_ref(), address, address, Protocol::Companion);
        let loopback = host.server_info(address, address, true);
        assert!(loopback.contains("<PairStatus>1</PairStatus>"));
        assert!(loopback.contains("<PiuLinkCompanionPort>48011</PiuLinkCompanionPort>"));
        host.port = 45689;
        host.companion_port = 45711;
        assert!(
            host.server_info(address, address, false)
                .contains("<PiuLinkCompanionPort>45711</PiuLinkCompanionPort>")
        );
        host.port = DEFAULT_GAMESTREAM_PORT;
        assert!(loopback.contains("<mac>00:00:00:00:00:00</mac>"));
        for body in [
            json!({"sessionId":Uuid::new_v4().to_string(),"action":"list"}),
            json!({"sessionId":Uuid::new_v4().to_string(),"action":"capture","key":"macos:12"}),
            json!({"sessionId":Uuid::new_v4().to_string(),"action":"capture","key":"macos:12","exclusive":true}),
            json!({"sessionId":Uuid::new_v4().to_string(),"action":"create","expectedCount":0}),
        ] {
            let session_display = CompanionRequest {
                method: "POST".into(),
                path: displays::SESSION_PATH.into(),
                body: Zeroizing::new(serde_json::to_vec(&body).unwrap()),
                microphone_session: None,
            };
            assert_eq!(
                host.companion_response(&session_display, channel, client_cert.as_ref())
                    .unwrap(),
                (403, json!({"error": "session_required"})),
            );
        }
        let asset = |host: &Host, suffix: &str, owner: Option<&[u8]>| {
            let bytes = format!("GET /appasset{suffix} HTTP/1.1\r\n\r\n").into_bytes();
            let request_len = bytes.len();
            let mut stream = io::Cursor::new(bytes);
            host.request(
                &mut stream,
                address,
                address,
                owner,
                Instant::now() + REQUEST_TIMEOUT,
            )
            .unwrap();
            stream.into_inner().split_off(request_len)
        };
        let desktop = asset(&host, "?appid=1", Some(client_cert.as_ref()));
        assert!(desktop.starts_with(b"HTTP/1.1 200 OK\r\nContent-Type: image/png\r\n"));
        assert!(desktop.ends_with(DESKTOP_ART));
        let path = directory.path().join("No cover.app");
        fs::create_dir_all(path.join("Contents")).unwrap();
        fs::write(path.join("Contents/Info.plist"), "<plist><dict/></plist>").unwrap();
        let published = host
            .catalog
            .publish(&json!({"name":"No cover","path":path}).to_string())
            .unwrap();
        let missing_cover = format!("?appid={}", published[1].id);
        for suffix in ["", "?appid=unknown", "?appid=20260824", &missing_cover] {
            let response = asset(&host, suffix, Some(client_cert.as_ref()));
            assert!(response.ends_with(b"<root status_code=\"404\"></root>"));
        }
        assert!(asset(&host, "?appid=1", None).ends_with(b"<root status_code=\"403\"></root>"));
        for (action, status, error) in [
            ("textFocus", 403, "session_required"),
            ("viewportPointer", 403, "session_required"),
            ("viewportCaret", 403, "session_required"),
            ("virtualMicrophoneUse", 403, "session_required"),
        ] {
            let input_status = CompanionRequest {
                method: "POST".into(),
                path: INPUT_STATUS_PATH.into(),
                body: Zeroizing::new(
                    serde_json::to_vec(
                        &json!({"sessionId": Uuid::new_v4().to_string(), "action": action}),
                    )
                    .unwrap(),
                ),
                microphone_session: None,
            };
            assert_eq!(
                host.companion_response(&input_status, channel, client_cert.as_ref())
                    .unwrap(),
                (status, json!({"error":error})),
            );
        }
        let probe = CompanionRequest {
            method: "POST".into(),
            path: clipboard::PATH.into(),
            body: Zeroizing::new(
                serde_json::to_vec(&json!({"sessionId": Uuid::new_v4().to_string()})).unwrap(),
            ),
            microphone_session: None,
        };
        assert_eq!(
            host.companion_response(&probe, channel, client_cert.as_ref())
                .unwrap(),
            (404, json!({"error":"unsupported"}))
        );
        // No actual clipboard process is called for an inactive session.
        host.clipboard = Some(directory.path().join("missing fixture helper"));
        assert_eq!(
            host.companion_response(&probe, channel, client_cert.as_ref())
                .unwrap(),
            (403, json!({"error":"session_required"}))
        );
        let mut file_request = CompanionRequest {
            method: "POST".into(),
            path: transfer_peers::PAIR_PATH.into(),
            body: Zeroizing::new(
                br#"{"deviceId":"android-12345678","deviceName":"Test phone"}"#.to_vec(),
            ),
            microphone_session: None,
        };
        assert_eq!(
            host.companion_response(&file_request, channel, client_cert.as_ref())
                .unwrap(),
            (409, json!({"error":"transfer_update_required"})),
        );
        file_request.body = Zeroizing::new(
            br#"{"deviceId":"android-12345678","deviceName":"Test phone","transport":"tls-v2","refreshOnly":true}"#.to_vec()
        );
        let (status, file_pair) = host
            .companion_response(&file_request, channel, client_cert.as_ref())
            .unwrap();
        assert_eq!(status, 200);
        assert_eq!(file_pair["status"], "ready");
        assert_eq!(file_pair["transport"], "tls-v2");
        assert_eq!(file_pair["port"], transfer::PORT);
        assert!(file_pair.get("receiverPort").is_none());
        let token = file_pair["token"].as_str().unwrap();
        let windows_binding = |port| CompanionRequest {
            method: "POST".into(),
            path: transfer_peers::PAIR_PATH.into(),
            body: Zeroizing::new(
                serde_json::to_vec(&json!({
                    "deviceId":"android-12345678","deviceName":"Test phone","transport":"tls-v2",
                    "receiverPort":port,
                }))
                .unwrap(),
            ),
            microphone_session: None,
        };
        let (status, alternately_bound) = host
            .companion_response(&windows_binding(48013), channel, client_cert.as_ref())
            .unwrap();
        assert_eq!(status, 200);
        assert_eq!(alternately_bound["receiverPort"], 48013);
        assert_eq!(alternately_bound["port"], transfer::PORT);
        assert_eq!(alternately_bound["token"], token);
        assert_eq!(
            host.companion_response(&windows_binding(48014), channel, client_cert.as_ref())
                .unwrap(),
            (400, json!({"error":"invalid_request"})),
        );
        assert!(host.files.as_ref().unwrap().peers.validate(
            client_cert.as_ref(),
            "android-12345678",
            token
        ));
        let device = host
            .device_command("devices", std::iter::empty())
            .unwrap()
            .remove(0);
        let id = device["id"].as_str().unwrap();
        assert!(host
            .device_command("device-enabled", [id, "False"].into_iter())
            .is_err());
        assert_eq!(host.identity.tls().unwrap().1, [client_cert.clone()]);
        host.access
            .lock()
            .unwrap()
            .prepare(Uuid::new_v4(), channel, 12);

        let disabled = host
            .device_command("device-enabled", [id, "false"].into_iter())
            .unwrap();
        assert_eq!(
            disabled,
            [json!({"id": id, "name": "Test device", "enabled": false})]
        );
        assert!(!host.identity.authorized(client_cert.as_ref()).unwrap());
        assert!(asset(&host, "?appid=1", Some(client_cert.as_ref()))
            .ends_with(b"<root status_code=\"403\"></root>"));
        assert!(host.identity.tls().is_err());
        assert_eq!(
            host.companion_response(&file_request, channel, client_cert.as_ref())
                .unwrap(),
            (403, json!({"error":"device_not_paired"})),
        );
        assert!(!host.files.as_ref().unwrap().peers.validate(
            client_cert.as_ref(),
            "android-12345678",
            token
        ));
        assert!(host.access.lock().unwrap().pending_display.is_none());
        drop(host);

        let identity = prepare_profile(&host_profile).unwrap();
        assert!(!identity.authorized(client_cert.as_ref()).unwrap());
        let host = fixture_host(identity, &host_profile);
        assert_eq!(
            host.device_command("devices", std::iter::empty()).unwrap(),
            disabled
        );
        assert_eq!(
            host.device_command("device-enabled", [id, "true"].into_iter())
                .unwrap(),
            [device]
        );
        assert_eq!(host.identity.tls().unwrap().1, [client_cert.clone()]);
        let (status, repaired) = host
            .companion_response(&file_request, channel, client_cert.as_ref())
            .unwrap();
        assert_eq!(status, 200);
        assert_ne!(repaired["token"], file_pair["token"]);
    }

    #[test]
    fn protected_enrollment_is_not_a_legacy_pin_pairing() {
        let directory = tempfile::tempdir().unwrap();
        let host_profile = directory.path().join("host");
        let identity = prepare_profile(&host_profile).unwrap();
        let protected = prepare_profile(&directory.path().join("protected")).unwrap();
        let legacy = prepare_profile(&directory.path().join("legacy")).unwrap();
        let protected_pem = std::str::from_utf8(&protected.public_pem).unwrap();
        let legacy_pem = std::str::from_utf8(&legacy.public_pem).unwrap();
        let protected_cert = crate::identity::certificate(&protected.public_pem).unwrap();
        let legacy_cert = crate::identity::certificate(&legacy.public_pem).unwrap();

        identity
            .authorize_device_access(protected_pem, "Protected device")
            .unwrap();
        identity
            .authorize_named(legacy_pem, "Legacy device")
            .unwrap();
        identity
            .authorize_device_access(legacy_pem, "Keep legacy admission")
            .unwrap();
        drop(identity);

        let identity = prepare_profile(&host_profile).unwrap();
        assert_eq!(
            identity.tls_for_mode(false).unwrap().1,
            [legacy_cert.clone()]
        );
        assert_eq!(
            identity.tls_for_mode(true).unwrap().1,
            [protected_cert.clone(), legacy_cert]
        );
        assert!(!identity
            .authorized_for_mode(protected_cert.as_ref(), false)
            .unwrap());
        assert!(identity
            .authorized_for_mode(protected_cert.as_ref(), true)
            .unwrap());

        identity
            .authorize_named(protected_pem, "An explicitly PIN-paired device")
            .unwrap();
        assert!(identity
            .authorized_for_mode(protected_cert.as_ref(), false)
            .unwrap());
    }

    #[test]
    fn display_option_is_an_explicit_nonzero_u32() {
        let helper = std::env::current_exe().unwrap();
        let parse = |display: Option<&str>| {
            let mut args = vec![
                "--profile".into(),
                "profile".into(),
                "--capture".into(),
                helper.to_string_lossy().into_owned(),
            ];
            if let Some(value) = display {
                args.extend(["--display-id".into(), value.into()]);
            }
            Options::parse(args)
        };
        assert_eq!(parse(None).unwrap().display, None);
        assert_eq!(parse(Some("4294967295")).unwrap().display, Some(u32::MAX));
        for invalid in ["0", "-1", "4294967296", "unknown"] {
            assert!(parse(Some(invalid)).is_err());
        }
    }

    #[test]
    fn managed_ports_follow_profile_without_moving_companion_or_file_transfer() {
        let profile = tempfile::tempdir().unwrap();
        let helper = env::current_exe().unwrap();
        let inbox = profile.path().join("inbox");
        let parse = |extra: &[&str]| {
            Options::parse(
                [
                    "--profile", profile.path().to_str().unwrap(),
                    "--capture", helper.to_str().unwrap(),
                    "--file-inbox", inbox.to_str().unwrap(),
                ]
                .into_iter()
                .chain(extra.iter().copied())
                .map(str::to_string),
            )
            .unwrap()
        };
        let ports = |options: Options| (options.port, options.companion_port, options.file_port);
        assert_eq!(ports(parse(&[])), (48989, 48011, Some(48012)));
        fs::write(profile.path().join("sunshine.conf"),
            "\u{feff}# port = 45600\nPORT = 48011\nport = 49989\n").unwrap();
        assert_eq!(ports(parse(&[])), (49989, 48011, Some(48012)));
        assert_eq!(ports(parse(&["--port", "47989", "--managed-ports"])), (47989, 48011, Some(48012)));
        assert_eq!(ports(parse(&["--port", "49180"])), (49180, 49202, Some(49203)));
        assert!(valid_managed_port(65514));
        assert!(!valid_managed_port(65515));
        assert!(!valid_managed_port(47990)); // RTSP overlaps the Companion listener.
        assert!(!valid_managed_port(48018)); // TLS overlaps the private Companion listener.
    }

    #[test]
    fn headless_capture_requires_isolated_loopback_and_private_fixture_profile() {
        let temp = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()
            .unwrap();
        let profile = temp.path().join("profile");
        let helper = env::current_exe().unwrap();
        let parse = |bind: Option<&str>, port: &str, profile: &Path, extra: &[&str]| {
            let mut args = vec![
                "--headless-capture".into(),
                "--profile".into(),
                profile.to_string_lossy().into_owned(),
                "--capture".into(),
                helper.to_string_lossy().into_owned(),
                "--port".into(),
                port.into(),
            ];
            if let Some(bind) = bind {
                args.extend(["--bind".into(), bind.into()]);
            }
            args.extend(extra.iter().map(|value| (*value).to_owned()));
            Options::parse(args)
        };
        let localhost = Some("127.0.0.1");
        assert!(
            parse(localhost, "49180", &profile, &[])
                .unwrap()
                .headless_capture
        );
        assert!(
            parse(Some("::1"), "49180", &profile, &[])
                .unwrap()
                .headless_capture
        );
        assert!(parse(Some("::"), "49180", &profile, &[]).is_err());
        assert!(parse(Some("::1%1"), "49180", &profile, &[]).is_err());
        assert!(parse(None, "49180", &profile, &[]).is_err());
        assert!(parse(Some("0.0.0.0"), "49180", &profile, &[]).is_err());
        assert!(parse(localhost, "47989", &profile, &[]).is_err());
        assert!(parse(localhost, "48989", &profile, &[]).is_err());
        assert!(parse(localhost, "49180", &profile, &["--managed-ports"]).is_err());
        assert!(parse(localhost, "49180", Path::new("profile"), &[]).is_err());
        assert!(parse(localhost, "49180", &profile, &["--display-id", "10"]).is_err());
        assert!(parse(localhost, "49180", &profile, &["--clipboard", "true"]).is_err());
        fs::create_dir(&profile).unwrap();
        assert!(parse(localhost, "49180", &profile, &[]).is_err());
        fs::remove_dir(&profile).unwrap();
        std::os::unix::fs::symlink(temp.path().join("absent"), &profile).unwrap();
        assert!(parse(localhost, "49180", &profile, &[]).is_err());
        fs::remove_file(&profile).unwrap();
        fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o755)).unwrap();
        assert!(parse(localhost, "49180", &profile, &[]).is_err());
    }

    #[test]
    fn capture_probe_enables_only_verified_codec_profiles() {
        for output in [
            b"".as_slice(),
            b"h264",
            b"hevc",
            b"h264 HEVC HDR",
            b"h264 hevc-main10",
            b"av1",
            b"h264 av1-main10",
            b"h264 AV1",
        ] {
            assert_eq!(codec_support(output), CodecSupport::AVC_ONLY);
        }
        let support = codec_support(b"h264 hevc\n");
        assert_eq!(support.flags(), 0x101);
        assert_eq!(codec_support(b"h264 hevc hevc-main10\n").flags(), 0x301);
        assert_eq!(
            codec_support(b"h264 hevc hevc-main10 hevc-444").flags(),
            0x80301
        );
        assert_eq!(
            codec_support(b"h264 hevc hevc-main10 hevc-444-main10").flags(),
            0x100301
        );
        let mut description = String::new();
        support.describe(&mut description);
        assert_eq!(description, "sprop-parameter-sets=AAAAAU\n");
        let av1 = codec_support(b"h264 av1\n");
        assert_eq!(av1.flags(), 0x10001);
        assert_eq!(
            codec_support(b"h264 hevc hevc-main10 av1\n").flags(),
            0x10301
        );
        assert_eq!(av1.max_hevc_luma(), 0);
        description.clear();
        av1.describe(&mut description);
        assert_eq!(description, "a=rtpmap:98 AV1/90000\n");
    }

    #[test]
    fn prepare_profile_recovers_empty_or_partial_identity_without_state() {
        let root = tempfile::tempdir().unwrap();

        let empty_profile = root.path().join("empty-cert");
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&empty_profile)
            .unwrap();
        fs::write(empty_profile.join("host.pem"), b"").unwrap();
        let host = prepare_profile(&empty_profile).unwrap();
        assert!(!host.public_pem.is_empty());
        assert!(!host.id.is_empty());
        assert!(non_empty_file(&empty_profile.join("host.pem")).unwrap());
        assert!(non_empty_file(&empty_profile.join("host-key.pem")).unwrap());

        let partial_profile = root.path().join("partial-cert");
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&partial_profile)
            .unwrap();
        fs::write(partial_profile.join("host.pem"), b"partial").unwrap();
        let host = prepare_profile(&partial_profile).unwrap();
        assert!(!host.public_pem.is_empty());
        assert!(!host.id.is_empty());
        assert!(non_empty_file(&partial_profile.join("host.pem")).unwrap());
        assert!(non_empty_file(&partial_profile.join("host-key.pem")).unwrap());
    }

    #[test]
    fn prepare_profile_refuses_to_rotate_when_state_exists_and_key_is_missing() {
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().join("state-without-key");
        fs::DirBuilder::new().mode(0o700).create(&profile).unwrap();
        fs::write(
            profile.join("state.json"),
            br#"{"root":{"uniqueid":"11111111-1111-1111-1111-111111111111","named_devices":[]}}"#,
        )
        .unwrap();
        fs::write(profile.join("host.pem"), b"partial").unwrap();

        let err = prepare_profile(&profile).err().unwrap();
        assert!(
            err.to_string()
                .contains("Host certificate and private key must both exist"),
            "unexpected error: {err:#}"
        );
        assert_eq!(fs::read(profile.join("host.pem")).unwrap(), b"partial");
        assert!(!profile.join("host-key.pem").try_exists().unwrap());
    }
}
