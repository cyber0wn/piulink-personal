#![cfg_attr(not(windows), allow(dead_code))]
#[cfg(any(not(any(windows, target_os = "macos")), all(test, windows)))]
#[cfg_attr(all(test, windows), allow(dead_code))]
mod platform;
#[cfg(any(not(any(windows, target_os = "macos")), all(test, windows)))]
#[cfg_attr(all(test, windows), allow(dead_code))]
mod portable_host;
#[cfg(any(not(any(windows, target_os = "macos")), all(test, windows)))]
mod portable_access_unit;
#[cfg(any(not(any(windows, target_os = "macos")), all(test, windows)))]
mod portable_audio_packet;
#[cfg(any(not(any(windows, target_os = "macos")), all(test, windows)))]
mod portable_stream;
#[cfg(any(not(any(windows, target_os = "macos")), all(test, windows)))]
#[path = "../../integration/macos-host/src/control.rs"]
mod portable_control;
#[cfg(any(not(any(windows, target_os = "macos")), all(test, windows)))]
#[path = "../../integration/wire/macos_video_block.rs"]
mod video_block;
#[cfg(any(not(any(windows, target_os = "macos")), all(test, windows)))]
#[path = "../../integration/macos-host/src/video.rs"]
mod portable_video;
#[cfg(windows)]
mod adapter_mac;
#[cfg(windows)]
mod admin;
#[cfg(windows)]
mod admin_browse;
#[cfg(windows)]
mod admin_credentials;
#[cfg(windows)]
mod admin_password;
#[cfg(windows)]
mod app_catalog;
#[cfg(windows)]
mod app_lifecycle;
#[cfg(windows)]
mod app_process;
#[cfg(windows)]
mod bootstrap;
#[cfg(windows)]
mod process_state;
#[cfg(not(target_os = "macos"))]
#[path = "../../integration/wire/announce.rs"]
mod announce;
#[cfg(windows)]
mod stream_budget;
#[cfg(any(not(any(windows, target_os = "macos")), all(test, windows)))]
#[path = "../../integration/wire/annexb.rs"]
mod annexb;
#[cfg(not(target_os = "macos"))]
#[path = "../../integration/wire/app_id.rs"]
mod app_id;
#[cfg(windows)]
mod audio;
#[cfg(windows)]
mod audio_capture;
#[cfg(windows)]
mod audio_exclude;
#[cfg(windows)]
mod audio_format;
#[cfg(windows)]
mod audio_route;
#[cfg(windows)]
mod auto_unlock;
#[cfg(windows)]
mod colorspace;
#[cfg(windows)]
mod codec;
#[cfg(not(target_os = "macos"))]
mod codec_support;
#[cfg(windows)]
mod control_transport;
#[cfg(windows)]
mod encoder_policy;
#[cfg(not(target_os = "macos"))]
#[path = "../../integration/wire/audio_sender.rs"]
mod audio_sender;
#[cfg(windows)]
mod display;
#[cfg(windows)]
mod display_modes;
#[cfg(windows)]
mod display_release;
#[cfg(windows)]
mod display_power;
#[cfg(windows)]
mod display_persistence;
#[cfg(windows)]
mod diagnostics;
#[cfg(windows)]
mod diagnostics_history;
#[cfg(windows)]
mod engine_config;
#[cfg(windows)]
mod encoded_frame;
#[cfg(windows)]
mod capture_queue;
#[cfg(windows)]
mod capture_topology;
#[cfg(windows)]
mod shared_capture;
#[cfg(windows)]
mod frame_rate;
#[cfg(not(target_os = "macos"))]
#[path = "../../integration/wire/fec.rs"]
mod fec;
#[cfg(windows)]
mod gamepad;
#[cfg(windows)]
mod usb_gamepad;
#[cfg(windows)]
mod gamepad_report;
#[cfg(windows)]
mod gamestream_warning;
#[cfg(not(target_os = "macos"))]
mod identity;
#[cfg(windows)]
mod input;
#[cfg(windows)]
mod unicode_input;
#[cfg(windows)]
mod native_pointer;
#[cfg(windows)]
mod nvprefs;
#[cfg(windows)]
mod pointer_geometry;
#[cfg(windows)]
mod pointer_packet;
#[cfg(not(target_os = "macos"))]
#[path = "../../integration/wire/input_batch.rs"]
mod input_batch;
#[cfg(not(target_os = "macos"))]
#[path = "../../integration/wire/keyboard.rs"]
mod keyboard;
#[cfg(windows)]
mod listener;
#[cfg(not(any(windows, target_os = "macos")))]
#[path = "../../integration/wire/host_address.rs"]
mod listener;
#[cfg(windows)]
#[cfg(test)]
#[path = "tests/dual_stack_wire.rs"]
mod dual_stack_wire;
#[cfg(windows)]
mod mdns;
#[cfg(windows)]
mod media;
#[cfg(not(target_os = "macos"))]
mod media_udp;
#[cfg(windows)]
mod network_send;
#[cfg(windows)]
mod traffic_qos;
#[cfg(windows)]
mod upnp_gateway;
#[cfg(windows)]
mod upnp_policy;
#[cfg(windows)]
mod upnp_worker;
#[cfg(windows)]
mod upnp_v6;
#[cfg(windows)]
mod upnp_v6_http;
#[cfg(windows)]
mod windows_addresses;
#[cfg(windows)]
mod windows_credentials;
#[cfg(windows)]
mod windows_timer;
#[cfg(windows)]
#[path = "windows_udp.rs"]
mod udp;
#[cfg(not(target_os = "macos"))]
#[path = "../../integration/wire/media_crypto.rs"]
mod media_crypto;
#[cfg(not(target_os = "macos"))]
#[path = "../../integration/wire/recovery.rs"]
mod recovery;
#[cfg(not(target_os = "macos"))]
#[path = "../../integration/wire/rtsp_record.rs"]
mod rtsp_record;
#[cfg(not(target_os = "macos"))]
mod rtsp_request;
#[cfg(not(target_os = "macos"))]
#[path = "../../integration/wire/rtsp_setup_target.rs"]
mod rtsp_setup_target;
#[cfg(windows)]
mod session;
#[cfg(windows)]
mod session_timeout;
#[cfg(windows)]
mod teardown_watchdog;
#[cfg(windows)]
mod owned_vdd_client;
#[cfg(windows)]
mod secure_input_wire;
#[cfg(windows)]
mod secure_input_client;
#[cfg(windows)]
mod secure_capture_wire;
#[cfg(windows)]
mod secure_capture_client;
#[cfg(windows)]
mod stream_mouse_keys;
#[cfg(windows)]
mod stream_platform;
#[cfg(not(target_os = "macos"))]
mod paired_clients;
#[cfg(windows)]
mod video_control;
#[cfg(not(target_os = "macos"))]
#[path = "../../integration/wire/video_fec.rs"]
mod video_fec;
#[cfg(not(target_os = "macos"))]
#[path = "../../integration/wire/video_cipher.rs"]
mod video_cipher;
#[cfg(not(target_os = "macos"))]
#[path = "../../integration/wire/video_header.rs"]
mod video_header;
#[cfg(not(target_os = "macos"))]
#[path = "../../integration/wire/video_sender.rs"]
mod video_sender;
#[cfg(windows)]
mod vigembus_install;
#[cfg(windows)]
mod vigembus_status;
#[cfg(windows)]
mod wasapi;


#[cfg(not(target_os = "macos"))]
pub(crate) type Query = std::collections::HashMap<String, String>;

#[cfg(not(target_os = "macos"))]
#[allow(unused_imports)]
use anyhow::{ensure, Context, Result};
#[cfg(windows)]
use identity::Identity;
#[cfg(windows)]
use listener::{Bind, HostAddress};
#[cfg(windows)]
use rustls::{ServerConnection, StreamOwned};
#[cfg(windows)]
use std::{
    env,
    io::{self, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

#[cfg(windows)]
struct Host {
    catalog: app_catalog::Catalog,
    advertised_encoder: Mutex<Option<encoder_policy::Selection>>,
    identity: Identity,
    sessions: session::Sessions,
    name: String,
    port: u16,
    connections: AtomicUsize,
    gate: Option<admin::Gate>,
    owned_vdd: Option<owned_vdd_client::Client>,
    upnp: Vec<upnp_worker::Worker>,
    discovery: Mutex<Option<mdns::Publisher>>,
}

#[cfg(windows)]
impl Host {
    fn video_selection(&self) -> Result<Option<encoder_policy::Selection>> {
        let current = self.sessions.active_encoder();
        let mut advertised = self.advertised_encoder.lock().unwrap();
        if let Some(encoder) = current {
            *advertised = Some(encoder);
        } else if let Ok(selection) = codec::select(&self.catalog.video) {
            *advertised = selection;
        }
        Ok(*advertised)
    }

    fn video_support(&self) -> Result<codec_support::CodecSupport> {
        Ok(self.video_selection()?.map_or(codec_support::CodecSupport::AVC_ONLY, |selection| selection.support))
    }

    fn server_info(
        &self,
        authenticated: bool,
        has_unique_id: bool,
        local: HostAddress,
    ) -> Result<String> {
        let (current_app, _) = self.sessions.status();
        let codecs = self.video_support()?;
        let mac = adapter_mac::server_info_mac(authenticated, local);
        let paired_tags = if authenticated {
            format!("<PiuLinkLocked>{}</PiuLinkLocked><PiuLinkGamepadModes>{}</PiuLinkGamepadModes>",
                u8::from(auto_unlock::can_auto_unlock()), self.catalog.input.client_gamepad_modes())
        } else {
            String::new()
        };
        Ok(format!(
            concat!(
                "<hostname>{}</hostname><uniqueid>{}</uniqueid>",
                "<appversion>7.1.431.-1</appversion><GfeVersion>3.23.0.74</GfeVersion>",
                "<HttpsPort>{}</HttpsPort><ExternalPort>{}</ExternalPort>",
                "<LocalIP>{}</LocalIP><PiuLinkDeviceAccess>{}</PiuLinkDeviceAccess><mac>{}</mac>",
                "<PairStatus>{}</PairStatus><currentgame>{}</currentgame>",
                "<state>{}</state><ServerCodecModeSupport>{}</ServerCodecModeSupport>",
                "<MaxLumaPixelsHEVC>{}</MaxLumaPixelsHEVC><piulink_control>1</piulink_control>{}"
            ),
            escape(&self.name),
            escape(&self.identity.id),
            self.port - 5,
            self.port,
            local.advertised_ipv4(),
            u8::from(self.gate.is_some()),
            mac,
            u8::from(authenticated && has_unique_id),
            current_app.unwrap_or(0),
            if current_app.is_some() {
                "SUNSHINE_SERVER_BUSY"
            } else {
                "SUNSHINE_SERVER_FREE"
            },
            codecs.flags(), codecs.max_hevc_luma(), paired_tags
        ))
    }

    fn request(
        &self,
        stream: &mut (impl Read + Write),
        peer: HostAddress,
        local: HostAddress,
        owner: Option<&[u8]>,
    ) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut header = Vec::with_capacity(4096);
        let mut chunk = [0u8; 2048];
        while !header.windows(4).any(|s| s == b"\r\n\r\n") {
            ensure!(
                Instant::now() < deadline && header.len() < 16384,
                "request header exceeded limit"
            );
            let n = stream.read(&mut chunk)?;
            ensure!(n > 0, "connection closed");
            header.extend_from_slice(&chunk[..n]);
        }
        let method_is_post;
        let path_owned: String;
        let mut q = Query::new();
        let content_length;
        let body_offset;
        {
            let mut fields = [httparse::EMPTY_HEADER; 48];
            let mut req = httparse::Request::new(&mut fields);
            let httparse::Status::Complete(offset) = req.parse(&header)? else {
                anyhow::bail!("incomplete HTTP request");
            };
            body_offset = offset;
            let method = req.method.context("missing HTTP method")?;
            let target = req.path.context("missing request target")?;
            let (p, query) = target.split_once('?').unwrap_or((target, ""));
            ensure!(
                method == "GET" || (method == "POST" && p == "/piulink/auto-unlock"),
                "unexpected HTTP method"
            );
            method_is_post = method == "POST";
            path_owned = p.to_owned();
            content_length = req
                .headers
                .iter()
                .find(|h| h.name.eq_ignore_ascii_case("content-length"))
                .and_then(|h| std::str::from_utf8(h.value).ok())
                .and_then(|s| s.trim().parse::<usize>().ok());
            for (key, value) in form_urlencoded::parse(query.as_bytes()) {
                ensure!(
                    q.insert(key.to_ascii_lowercase(), value.into_owned())
                        .is_none(),
                    "duplicate parameter"
                );
            }
        }
        let path = path_owned.as_str();
        let authenticated = match owner {
            Some(owner) => self.identity.authorized(owner)?,
            None => false,
        };
        let mut status_message: Option<String> = None;
        let (code, body) = match path {
            "/piulink/auto-unlock" if method_is_post => {
                if !authenticated {
                    (403, String::new())
                } else {
                    const MAX_UNLOCK_BODY: usize = 1024;
                    let total_len = content_length.unwrap_or(0);
                    if total_len == 0 || total_len > MAX_UNLOCK_BODY {
                        (400, "<auto_unlock>invalid</auto_unlock>".into())
                    } else {
                        let mut raw_body = zeroize::Zeroizing::new(Vec::with_capacity(total_len));
                        let already = &header[body_offset..];
                        let take_now = already.len().min(total_len);
                        raw_body.extend_from_slice(&already[..take_now]);
                        if raw_body.len() < total_len {
                            let start = raw_body.len();
                            raw_body.resize(total_len, 0);
                            stream.read_exact(&mut raw_body[start..])?;
                        }
                        header.fill(0);
                        chunk.fill(0);
                        #[derive(serde::Deserialize)]
                        struct AutoUnlockBody {
                            credential: String,
                        }
                        match serde_json::from_slice::<AutoUnlockBody>(&raw_body) {
                            Ok(payload) if auto_unlock::valid_credential(&payload.credential) => {
                                let outcome =
                                    auto_unlock::trigger(zeroize::Zeroizing::new(payload.credential));
                                (200, format!("<auto_unlock>{}</auto_unlock>", outcome.as_str()))
                            }
                            _ => (400, "<auto_unlock>invalid</auto_unlock>".into()),
                        }
                    }
                }
            }
            "/serverinfo" => (
                200,
                self.server_info(authenticated, q.contains_key("uniqueid"), local)?,
            ),
            "/pair"
                if authenticated
                    && q.get("phrase").map(String::as_str) == Some("pairchallenge") =>
            {
                (200, "<paired>1</paired>".into())
            }
            "/pair" => (403, "<paired>0</paired>".into()),
            "/unpair" => (200, String::new()),
            "/applist" if authenticated => {
                let mut body = String::new();
                let hdr = u8::from(self.video_support()?.hevc >= 3);
                for app in self.catalog.applications().iter() {
                    body.push_str(&format!("<App><IsHdrSupported>{hdr}</IsHdrSupported><AppTitle>{}</AppTitle><ID>{}</ID></App>", escape(&app.name), app.id));
                }
                (200, body)
            }
            "/appasset" if authenticated => {
                let bytes = self
                    .catalog
                    .artwork(q.get("appid").and_then(|s| app_catalog::parse_app_id(s).ok()));
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    bytes.len()
                );
                let mut payload = Vec::with_capacity(head.len() + bytes.len());
                payload.extend_from_slice(head.as_bytes());
                payload.extend_from_slice(&bytes);
                stream.write_all(&payload)?;
                stream.flush()?;
                return Ok(());
            }
            "/applist" | "/appasset" | "/launch" | "/resume" | "/cancel" if !authenticated => {
                (403, String::new())
            }
            "/launch" | "/resume" => {
                let client = owner.context("unpaired launch")?;
                let resume = path == "/resume";
                let prepared_display = self.gate.is_some();
                let start = |output: Option<String>| {
                    ensure!(self.identity.authorized(client)?, "pairing revoked");
                    let settings = &self.catalog.video;
                    let output = output.or_else(|| settings.output.as_deref().and_then(|name| {
                        display::configured_output(name).or_else(|| {
                            let can_activate = !prepared_display
                                && settings.display_preparation.is_some_and(|preparation| {
                                    preparation != engine_config::display_preparation::Preparation::Verify
                                });
                            can_activate.then(|| uuid::Uuid::parse_str(name).ok()).flatten()
                                .map(|id| id.braced().to_string())
                        })
                    }));
                    if resume {
                        return self.sessions.launch(
                            client, None, &q, peer, local, output, settings, prepared_display,
                        );
                    }
                    let id = app_catalog::parse_app_id(q.get("appid").context("missing application ID")?)?;
                    let apps = self.catalog.applications();
                    let app = app_catalog::find_app(&apps, id)
                        .or_else(|| {
                            // Earlier Rust builds published Desktop without its box art.
                            (id == app_id::application_ids(b"Desktop", 0)[0])
                                .then(|| {
                                    apps.iter()
                                        .find(|app| app.name == "Desktop" && app.desktop_only)
                                })
                                .flatten()
                        })
                        .context("unknown application")?;
                    self.sessions.launch(
                        client, Some(app), &q, peer, local, output, settings, prepared_display,
                    )
                };
                let result = match (&self.gate, q.get("piulinkprepared")) {
                    // 1. 携带 piulinkprepared 时走伴随显示准备门禁；已通过双向 TLS 配对且未携带该参数（如 9 位 ID + 密码直连）时直接放行启动
                    (Some(gate), Some(prepared)) => {
                        gate.launch(Some(prepared), client, peer, q.get("mode"), start)
                    }
                    _ => Some(start(None)),
                };
                let field = if resume { "resume" } else { "gamesession" };
                let confirmed = result
                    .map(|r| r.and_then(|pending| pending.map(session::Launch::wait).transpose()));
                match confirmed {
                    None => (403, String::new()),
                    Some(Ok(Some(port))) => (
                        200,
                        format!(
                            "<sessionUrl0>rtspenc://{}</sessionUrl0><{field}>1</{field}>",
                            local.with_port(port)
                        ),
                    ),
                    Some(Ok(_)) => (503, format!("<{field}>0</{field}>")),
                    Some(Err(error)) if error.is::<audio_route::SilentOutputUnavailable>() => {
                        status_message = Some(audio_route::NO_SILENT_OUTPUT.to_owned());
                        (503, format!("<{field}>0</{field}>"))
                    }
                    Some(Err(error)) => {
                        eprintln!("Host {path} failed with 400: {error:#}");
                        status_message = Some(format!("{error:#}"));
                        (400, format!("<{field}>0</{field}>"))
                    }
                }
            }
            "/cancel" => match self.sessions.cancel(
                owner.context("unpaired cancel")?, Duration::from_secs(4),
            ) {
                session::CancelOutcome::Finished => (200, "<cancel>1</cancel>".into()),
                session::CancelOutcome::StillStopping => (503, "<cancel>0</cancel><cancelpending>1</cancelpending>".into()),
                session::CancelOutcome::NotOwner => (403, String::new()),
            },
            _ => (404, String::new()),
        };
        let status = status_message.as_deref().map_or_else(String::new, |message| format!(" status_message=\"{}\"", escape(message).replace('"', "&quot;")));
        let xml = format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?><root status_code=\"{code}\"{status}>{body}</root>"
        );
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            xml.len(),
            xml
        );
        stream.write_all(response.as_bytes())?;
        stream.flush()?;
        Ok(())
    }

    fn serve(&self, mut socket: TcpStream, secure: bool) -> Result<()> {
        let peer = HostAddress::from(socket.peer_addr()?);
        let local = HostAddress::from(socket.local_addr()?);
        let _ = socket.set_nodelay(true);
        socket.set_read_timeout(Some(Duration::from_secs(5)))?;
        socket.set_write_timeout(Some(Duration::from_secs(5)))?;
        if !secure {
            let res = self.request(&mut socket, peer, local, None);
            thread::sleep(Duration::from_millis(25));
            let _ = socket.shutdown(std::net::Shutdown::Write);
            let _ = socket.set_read_timeout(Some(Duration::from_millis(250)));
            let _ = socket.read(&mut [0u8; 64]);
            return res;
        }
        let (tls, paired) = self.identity.tls()?;
        let mut conn = ServerConnection::new(tls)?;
        let deadline = Instant::now() + Duration::from_secs(10);
        while conn.is_handshaking() {
            ensure!(Instant::now() < deadline, "TLS handshake timed out");
            conn.complete_io(&mut socket)?;
        }
        let certificate = conn
            .peer_certificates()
            .and_then(|c| c.first())
            .context("missing client certificate")?;
        ensure!(paired.contains(certificate), "client certificate is not paired");
        let owner = certificate.as_ref().to_vec();
        let mut tls_stream = StreamOwned::new(conn, socket);
        self.request(&mut tls_stream, peer, local, Some(&owner))?;
        tls_stream.conn.send_close_notify();
        tls_stream.flush()?;
        thread::sleep(Duration::from_millis(25));
        let _ = tls_stream.sock.shutdown(std::net::Shutdown::Write);
        let _ = tls_stream.sock.set_read_timeout(Some(Duration::from_millis(250)));
        let _ = tls_stream.sock.read(&mut [0u8; 64]);
        Ok(())
    }

    fn shutdown(&self, mut status: i32) -> ! {
        // Service-stop, management restart, and listener failure can arrive together.
        static SHUTDOWN: Mutex<()> = Mutex::new(());
        let _shutdown = SHUTDOWN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        for upnp in &self.upnp {
            upnp.request_stop();
        }
        let discovery = self.begin_discovery_shutdown();
        self.sessions.shutdown();
        drop(discovery);
        for upnp in &self.upnp {
            upnp.stop();
        }
        let display = display_modes::recover_pending();
        if let Err(error) = audio_route::recover_on_start()
            .and(audio_route::recover_display_context()) {
            eprintln!("Audio restoration at service stop: {error}");
            status = 1;
        }
        if let Err(error) = stream_mouse_keys::recover() {
            eprintln!("Mouse Keys restoration at service stop: {error:#}");
            status = 1;
        }
        if let Err(error) = display {
            eprintln!("Display restoration at service stop: {error:#}");
            status = 1;
        }
        if let Err(error) = self.sessions.restore_nvidia() {
            eprintln!("NVIDIA global profile restoration at service stop: {error:#}");
            status = 1;
        }
        self.sessions.diagnostics().flush(std::time::Duration::from_millis(500));
        std::process::exit(status);
    }

    fn begin_discovery_shutdown(&self) -> Option<mdns::Publisher> {
        let publisher = self.discovery.lock().unwrap().take();
        if let Some(publisher) = &publisher {
            publisher.request_stop();
        }
        publisher
    }

}

#[cfg(windows)]
fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(windows)]
fn next_connection<T>(incoming: &mut impl Iterator<Item = io::Result<T>>) -> io::Result<Option<T>> {
    for result in incoming {
        match result {
            Ok(socket) => return Ok(Some(socket)),
            Err(error) if matches!(error.kind(), io::ErrorKind::Interrupted | io::ErrorKind::ConnectionAborted
                | io::ErrorKind::ConnectionReset | io::ErrorKind::TimedOut) => continue,
            Err(error) => return Err(error),
        }
    }
    Ok(None)
}

#[cfg(windows)]
fn listen(host: Arc<Host>, listener: TcpListener, secure: bool) -> io::Result<()> {
    let mut incoming = listener.incoming();
    while let Some(socket) = next_connection(&mut incoming)? {
        if host.connections.fetch_add(1, Ordering::Relaxed) >= 32 {
            host.connections.fetch_sub(1, Ordering::Relaxed);
            continue;
        }
        let host = host.clone();
        thread::spawn(move || {
            if let Err(error) = host.serve(socket, secure) {
                eprintln!("Host connection closed: {error}");
            }
            host.connections.fetch_sub(1, Ordering::Relaxed);
        });
    }
    Ok(())
}

#[cfg(windows)]
fn main() -> Result<()> {
    let args: Vec<_> = env::args().collect();
    if args.len() == 2 && args[1] == "--recover-audio" {
        return audio_route::recover_on_start();
    }
    if args.len() == 2 && args[1] == "--restore-nvprefs-undo" {
        return nvprefs::restore_legacy_undo();
    }
    if args.len() == 2 && args[1] == "--recover-worker-state" {
        let graphics = nvprefs::restore_legacy_undo();
        let mouse_keys = stream_mouse_keys::recover();
        let display_mode = display_modes::recover_pending();
        let audio = audio_route::recover_on_start()
            .and(audio_route::recover_display_context());
        if let Err(ref error) = audio {
            eprintln!("Audio worker recovery: {error:#}");
        }
        if let Err(ref error) = graphics {
            eprintln!("NVIDIA worker recovery: {error:#}");
        }
        if let Err(ref error) = mouse_keys {
            eprintln!("Mouse Keys worker recovery: {error:#}");
        }
        if let Err(ref error) = display_mode {
            eprintln!("Display worker recovery: {error:#}");
        }
        return audio.and(graphics).and(mouse_keys).and(display_mode);
    }
    let (stop_event, owned_vdd) = match &args[1..] {
        [installed, option, id] if installed == "--installed" && option == "--service-stop" => {
            let id = uuid::Uuid::parse_str(id)?;
            let stop = teardown_watchdog::open_service_stop(id)?;
            if stop.system_owned {
                secure_input_client::configure(id);
                secure_capture_client::configure(id);
            }
            let broker = stop.system_owned.then(|| owned_vdd_client::Client::new(id));
            (Some(stop), broker)
        }
        _ => (None, None),
    };
    let installed = stop_event.is_some() || (args.len() == 2 && args[1] == "--installed");
    let managed_profile = env::var_os("PIULINK_PROFILE_LOCALAPPDATA")
        .filter(|path| !path.is_empty())
        .or_else(|| env::var_os("LOCALAPPDATA"))
        .map(|path| std::path::PathBuf::from(path).join("PiuLink").join("RustHost"));
const DEFAULT_INSTALLED_HTTP_PORT: u16 = 48989;

fn parse_configured_port(config: &str) -> Option<u16> {
    for raw in config.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim().eq_ignore_ascii_case("port") {
            if let Ok(port) = value.trim().parse::<u16>() {
                if (1024..=65514).contains(&port) {
                    return Some(port);
                }
            }
        }
    }
    None
}

fn configured_installed_port(profile: &std::path::Path) -> u16 {
    std::fs::read_to_string(profile.join("sunshine.conf"))
        .ok()
        .and_then(|text| parse_configured_port(&text))
        .unwrap_or(DEFAULT_INSTALLED_HTTP_PORT)
}

    let (profile, port, name, standalone_bind, gated) = if installed {
        let profile = managed_profile.clone().context("missing Windows user profile")?;
        bootstrap::installed(&profile, &env::current_exe()?)?;
        if env::var_os("PIULINK_PROFILE_LOCALAPPDATA").is_none() {
            bootstrap::ensure_managed_credential(&profile)?;
        }
        let port = configured_installed_port(&profile);
        (
            profile,
            port,
            env::var("COMPUTERNAME")?,
            None,
            true,
        )
    } else {
        ensure!(
            args.len() == 4,
            "usage: piulink-stream-host PROFILE HTTP_PORT HOST_NAME or --installed"
        );
        let port = args[2].parse::<u16>()?;
        ensure!(port > 5 && port <= u16::MAX - 21, "invalid base port");
        let bind = Bind::development(
            &env::var("PIULINK_BIND_ADDRESS").unwrap_or_else(|_| "127.0.0.1".into()),
        )?;
        let gated = !bind.is_loopback()
            || env::current_exe()?
                .with_file_name("piulink-device-access.required")
                .try_exists()?;
        (
            std::path::PathBuf::from(&args[1]),
            port,
            args[3].clone(),
            Some(bind),
            gated,
        )
    };
    let managed = installed || managed_profile
        .and_then(|managed| managed.canonicalize().ok())
        .is_some_and(|managed| profile.canonicalize().is_ok_and(|path| path == managed));
    let identity = if installed { Identity::open(&profile)? } else { Identity::open_or_create(&profile)? };
    if let Err(error) = stream_mouse_keys::recover() {
        eprintln!("Mouse Keys: pending session restoration: {error:#}");
    }
    let catalog = app_catalog::Catalog::open(
        &profile,
        env::current_exe()?
            .parent()
            .context("missing engine directory")?
            .into(),
        installed,
    )?;
    let bind = match standalone_bind {
        Some(bind) => bind,
        None => catalog.configured_bind()?,
    };
    let http = bind.tcp(port)?;
    let https = bind.tcp(port - 5)?;
    let management = gated
        .then(|| TcpListener::bind((Ipv4Addr::LOCALHOST, port + 1)))
        .transpose()?;
    let mut sessions = session::Sessions::new(
        bind,
        port,
        catalog.stream_audio.then(|| catalog.sinks.clone()),
        catalog.fec_percentage,
        catalog.ping_timeout,
        catalog.input,
        diagnostics_history::open(&profile),
    )?;
    if stop_event.as_ref().is_some_and(|stop| stop.system_owned) {
        sessions.enable_teardown_watchdog()?;
    }
    sessions.recover_display_on_start();
    let audio_recovery = audio_route::recover_while_running()
        .and(audio_route::recover_display_context());
    if let Err(error) = &audio_recovery {
        eprintln!("Audio: pending output restoration: {error}");
    }
    if installed {
        sessions.configure_nvidia(catalog.nvidia_high_power, catalog.nvidia_global_dxgi);
    }
    if audio_recovery.is_err() {
        sessions.diagnostics().record(diagnostics::Event::AudioRecoveryFailed);
    }
    let mut upnp = Vec::new();
    if catalog.upnp && gated {
        for result in [
            bind.upnp_ipv4().map(|source| upnp_worker::Worker::start(source, port)),
            bind.upnp_ipv6().map(|source| upnp_worker::Worker::start_ipv6(source, port)),
        ].into_iter().flatten() {
            match result {
                Ok(worker) => upnp.push(worker),
                Err(error) => {
                    sessions.diagnostics().record(diagnostics::Event::UpnpUnavailable);
                    eprintln!("UPnP worker unavailable: {error}");
                }
            }
        }
    }
    let discovery = mdns::Publisher::start(name.clone(), http.local_addr()?).unwrap_or_else(|error| {
        sessions.diagnostics().record(diagnostics::Event::DiscoveryUnavailable);
        eprintln!("Windows mDNS discovery could not start: {error}");
        None
    });
    let host = Arc::new(Host {
        identity,
        sessions,
        catalog,
        advertised_encoder: Mutex::default(),
        name,
        port,
        connections: AtomicUsize::new(0),
        gate: gated.then(admin::Gate::default),
        owned_vdd,
        upnp,
        discovery: Mutex::new(discovery),
    });
    host.sessions.diagnostics().record(diagnostics::Event::ListenersReady);
    if let Some(management) = management {
        let prelogin = env::var_os("PIULINK_PROFILE_LOCALAPPDATA").is_some();
        let credentials = if managed && !prelogin {
            admin::CredentialMode::Managed {
                vault: windows_credentials::WindowsVault::canonical(),
                installed,
            }
        } else {
            admin::CredentialMode::Standalone
        };
        admin::start(host.clone(), management, credentials)?;
    }
    let secure = host.clone();
    thread::Builder::new().name("piulink-https".into()).spawn(move || {
        if let Err(error) = listen(secure.clone(), https, true) {
            eprintln!("HTTPS listener failed: {error}");
            secure.shutdown(1);
        }
    })?;
    let startup = host.clone();
    thread::spawn(move || {
        let event = match startup.video_selection() {
            Ok(Some(_)) => diagnostics::Event::VideoEncoderReady,
            Ok(None) => diagnostics::Event::VideoEncoderUnavailable,
            Err(error) => {
                eprintln!("Video encoder discovery at startup: {error}");
                diagnostics::Event::VideoEncoderUnavailable
            }
        };
        startup.sessions.diagnostics().record(event);
    });
    gamestream_warning::warn_if_enabled_on_default_port(port);
    println!("PiuLink Rust Host listening on {bind} port {port}");
    if let Some(event) = stop_event {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::{Foundation::WAIT_OBJECT_0, System::Threading::{WaitForSingleObject, INFINITE}};
        // The main listener keeps its normal error/exit behavior. A service stop thread
        // drains all media and application workers before ending the process.
        let managed = host.clone();
        thread::Builder::new().name("piulink-service-stop".into()).spawn(move || {
            if unsafe { WaitForSingleObject(event.event.as_raw_handle(), INFINITE) } != WAIT_OBJECT_0 {
                std::process::exit(1);
            }
            managed.shutdown(0);
        })?;
    }
    if let Err(error) = listen(host.clone(), http, false) {
        eprintln!("HTTP listener failed: {error}");
        host.shutdown(1);
    }
    host.shutdown(0)
}

#[cfg(all(test, windows))]
mod engine_benchmarks {
    use super::*;
    use std::hint::black_box;
    use std::time::Instant;

    #[test]
    fn listener_continues_after_a_client_disconnects_before_accept() {
        let mut accepts = [
            Err(io::Error::from(io::ErrorKind::ConnectionReset)),
            Err(io::Error::from(io::ErrorKind::ConnectionAborted)),
            Ok(3),
            Err(io::Error::from(io::ErrorKind::PermissionDenied)),
        ].into_iter();
        assert_eq!(next_connection(&mut accepts).unwrap(), Some(3));
        assert_eq!(next_connection(&mut accepts).unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    }

    fn median_us(loops: usize, mut f: impl FnMut()) -> f64 {
        for _ in 0..(loops / 4).max(1) {
            f();
        }
        let mut samples = Vec::with_capacity(7);
        for _ in 0..7 {
            let t0 = Instant::now();
            for _ in 0..loops {
                f();
            }
            samples.push(t0.elapsed().as_nanos() as f64 / 1000.0 / loops as f64);
        }
        samples.sort_by(f64::total_cmp);
        samples[3]
    }

    #[test]
    #[ignore = "benchmark"]
    fn engine_hotpath_benchmarks() {
        // 1. Control AES-128-GCM seal + open (36-byte mouse motion packet)
        let key = [0x42u8; 16];
        let mut wire = [0u8; 36];
        wire[24..28].copy_from_slice(&[0x06, 0x02, 8, 0]);
        let mut seq = 1u32;
        let ctrl_us = median_us(20_000, || {
            wire[24..28].copy_from_slice(&[0x06, 0x02, 8, 0]);
            assert!(media_crypto::control(black_box(&key), false, true, seq, &mut wire));
            assert!(media_crypto::control(black_box(&key), false, false, 0, &mut wire));
            seq = seq.wrapping_add(1);
        });
        println!("BENCH control-aes128gcm-roundtrip-36B: {:.3} us", ctrl_us);

        // 2. Audio AES-128-CBC PKCS#7 seal + open (256-byte Opus packet)
        let iv = [0x24u8; 16];
        let opus_in = [0x7au8; 256];
        let mut opus_enc = [0u8; 272];
        let mut opus_dec = [0u8; 272];
        let opus_us = median_us(10_000, || unsafe {
            let n = media_crypto::pl_opus_crypt(
                black_box(key.as_ptr()),
                16,
                iv.as_ptr(),
                true,
                opus_in.as_ptr(),
                opus_in.len(),
                opus_enc.as_mut_ptr(),
                opus_enc.len(),
            );
            assert_eq!(n, 272);
            let m = media_crypto::pl_opus_crypt(
                black_box(key.as_ptr()),
                16,
                iv.as_ptr(),
                false,
                opus_enc.as_ptr(),
                n as usize,
                opus_dec.as_mut_ptr(),
                opus_dec.len(),
            );
            assert_eq!(m, 256);
        });
        println!("BENCH audio-cbc-roundtrip-256B: {:.3} us", opus_us);

        // 3. Identity::tls() + 2x Identity::authorized() per HTTPS request
        let dir = tempfile::tempdir().unwrap();
        let (cert_pem, key_pem) = bootstrap::windows::new_identity().unwrap();
        std::fs::write(dir.path().join("host.pem"), &cert_pem).unwrap();
        std::fs::write(dir.path().join("host-key.pem"), key_pem.as_bytes()).unwrap();
        let id = Identity::open(dir.path()).unwrap();
        let (client_pem, _) = bootstrap::windows::new_identity().unwrap();
        let client_str = std::str::from_utf8(&client_pem).unwrap();
        id.authorize_named(client_str, "BenchClient").unwrap();
        let client_der = identity::certificate(&client_pem).unwrap();
        let id_us = median_us(40, || {
            let (cfg, _) = id.tls().unwrap();
            black_box(&cfg);
            assert!(id.authorized(client_der.as_ref()).unwrap());
            assert!(id.authorized(client_der.as_ref()).unwrap());
        });
        println!("BENCH identity-tls+2x-authorized: {:.3} us", id_us);

        // 4. admin_browse on System32 (executable listing)
        let browse_us = median_us(3, || {
            let (status, body) =
                admin_browse::response("path=C%3A%5CWindows%5CSystem32&type=executable");
            assert_eq!(status, 200);
            black_box(body);
        });
        println!("BENCH admin-browse-system32: {:.3} us ({:.2} ms)", browse_us, browse_us / 1000.0);
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn main() -> Result<()> {
    portable_host::run()
}

#[cfg(target_os = "macos")]
fn main() -> anyhow::Result<()> {
    piulink_macos_capture::run_host()
}
