use crate::{admin_password, app_catalog::changes::Change, identity::certificate, listener::HostAddress, paired_clients, Host};
use anyhow::{ensure, Context, Result};
use base64ct::{Base64, Encoding};
use rustls::{ServerConnection, StreamOwned};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    net::TcpListener,
    sync::{atomic::{AtomicUsize, Ordering}, Arc, Mutex},
    thread,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;
use crate::windows_credentials::WindowsVault;

#[path = "admin_csrf.rs"]
mod csrf;

struct Permit {
    id: String,
    owner: [u8; 32],
    address: HostAddress,
    expires: Instant,
}
struct DisplayLease {
    output: Option<String>,
    id: String,
    owner: [u8; 32],
    mode: String,
    ready: bool,
    expires: Instant,
}

#[derive(Default)]
struct Grants {
    permit: Option<Permit>,
    display: Option<DisplayLease>,
}
#[derive(Default)]
pub struct Gate(Mutex<Grants>);

impl Gate {
    fn arm(&self, id: &str, owner: [u8; 32], address: HostAddress) -> Result<()> {
        ensure!(
            id.len() == 36 && uuid::Uuid::parse_str(id).is_ok() && !address.ip().is_unspecified(),
            "invalid launch binding"
        );
        self.0.lock().unwrap().permit = Some(Permit {
            id: id.to_ascii_lowercase(),
            owner,
            address,
            expires: Instant::now() + Duration::from_secs(45),
        });
        Ok(())
    }
    fn revoke(&self, owner: Option<[u8; 32]>) {
        let mut grants = self.0.lock().unwrap();
        if grants
            .permit
            .as_ref()
            .is_some_and(|p| owner.is_none_or(|o| p.owner == o))
        {
            grants.permit = None;
        }
    }
    fn prepare(&self, obj: &Value, busy: impl FnOnce() -> bool) -> Result<()> {
        let id = obj["requestId"]
            .as_str()
            .context("missing display request ID")?;
        let owner = digest(obj["owner"].as_str().context("missing owner")?)?;
        ensure!(
            id.len() == 36 && uuid::Uuid::parse_str(id).is_ok(),
            "invalid display request ID"
        );
        let mut grants = self.0.lock().unwrap();
        ensure!(!busy(), "stream active");
        let now = Instant::now();
        if grants.display.as_ref().is_some_and(|l| l.expires <= now) {
            grants.display = None;
        }
        let same = grants
            .display
            .as_ref()
            .is_some_and(|l| l.id.eq_ignore_ascii_case(id) && l.owner == owner);
        match obj["action"].as_str().unwrap_or("") {
            "abort" => {
                if same {
                    grants.display = None;
                }
                return Ok(());
            }
            "" => {}
            _ => anyhow::bail!("unsupported display action"),
        }
        ensure!(
            grants.display.is_none() || same,
            "another display session owns the desktop"
        );
        let output = obj["output"].as_str().filter(|s| !s.is_empty());
        if let Some(id) = output {
            ensure!(
                obj["ready"] == true && id.len() <= 64,
                "invalid capture selection"
            );
            crate::display::output_index(id)?;
        }
        let mode = obj["mode"].as_str().unwrap_or("");
        ensure!(mode.len() <= 48, "invalid display mode");
        let ready = obj["ready"]
            .as_bool()
            .context("missing display readiness")?;
        let expires = grants
            .display
            .as_ref()
            .filter(|_| ready && same)
            .map_or(now + Duration::from_secs(45), |l| l.expires);
        grants.display = Some(DisplayLease {
            output: output.map(str::to_owned),
            id: id.to_ascii_lowercase(),
            owner,
            mode: mode.into(),
            ready,
            expires,
        });
        Ok(())
    }
    pub fn launch<T>(
        &self,
        id: Option<&String>,
        cert: &[u8],
        address: HostAddress,
        mode: Option<&String>,
        start: impl FnOnce(Option<String>) -> T,
    ) -> Option<T> {
        let mut grants = self.0.lock().unwrap();
        let owner = <[u8; 32]>::from(Sha256::digest(cert));
        let now = Instant::now();
        let permitted = grants.permit.as_ref().is_some_and(|p| {
            id.is_some_and(|requested| p.id.eq_ignore_ascii_case(requested))
                && p.address == address
                && p.expires > now
                && p.owner == owner
        });
        let prepared = grants.display.as_ref().is_some_and(|l| {
            id.is_some_and(|requested| l.id.eq_ignore_ascii_case(requested))
                && l.owner == owner
                && l.ready
                && l.expires > now
                && (l.mode.is_empty() || Some(&l.mode) == mode)
        });
        if !permitted || !prepared {
            return None;
        }
        grants.permit = None;
        let output = grants.display.take()?.output;
        Some(start(output))
    }
}

fn change_owned_display(
    host: &Host, obj: &Value,
) -> Result<crate::owned_vdd_client::State> {
    use crate::owned_vdd_client::{Action, State};
    let values = obj.as_object().context("invalid virtual display request")?;
    let action = match obj["action"].as_str() {
        Some("status") if values.len() == 1 => Action::Status,
        Some("enable") if values.len() == 3 => Action::Enable,
        Some("disable") if values.len() == 1 => Action::Disable,
        _ => anyhow::bail!("invalid virtual display command"),
    };
    let Some(client) = host.owned_vdd.as_ref() else {
        if action == Action::Status { return Ok(State::Absent); }
        anyhow::bail!("owned virtual display supervisor is unavailable");
    };

    match action {
        Action::Status => client.request(action).map_err(Into::into),
        Action::Disable => {
            // A missing or already stopped device requires no privileged mutation.
            let state = client.request(Action::Status)?;
            if matches!(state, State::Absent | State::Disabled) {
                return Ok(state);
            }
            ensure!(crate::display::safe_owned_monitor_detach()?,
                "restore the physical display topology before stopping the owned virtual display");
            client.request(action).map_err(Into::into)
        }
        Action::Enable => {
            let id = obj["requestId"].as_str().context("missing display request ID")?;
            ensure!(id.len() == 36 && uuid::Uuid::parse_str(id).is_ok(), "invalid display request ID");
            let owner = digest(obj["owner"].as_str().context("missing owner")?)?;
            let gate = host.gate.as_ref().context("device access is unavailable")?;
            let grants = gate.0.lock().unwrap();
            if grants.display.as_ref().is_some_and(|lease|
                lease.id == id && lease.owner == owner && lease.expires > Instant::now()) {
                ensure!(!host.sessions.display_busy(&owner), "another stream owns the desktop");
                return client.request(action).map_err(Into::into);
            }
            drop(grants);
            host.sessions.with_live_capture(id, &owner, |_| client.request(action).map_err(Into::into))
        }
    }
}


fn digest(s: &str) -> Result<[u8; 32]> {
    let mut result = [0; 32];
    hex::decode_to_slice(s, &mut result)?;
    Ok(result)
}
fn prelogin_token_authenticated(header: &str) -> bool {
    if std::env::var_os("PIULINK_PROFILE_LOCALAPPDATA").is_none() {
        return false;
    }
    let Ok(expected) = std::env::var("PIULINK_PRELOGIN_ADMIN_TOKEN") else {
        return false;
    };
    if expected.len() < 32 {
        return false;
    }
    let Some(token) = header.strip_prefix("Basic ") else {
        return false;
    };
    let Ok(raw) = Base64::decode_vec(token) else {
        return false;
    };
    let raw = Zeroizing::new(raw);
    let Some((user, pass)) = std::str::from_utf8(&raw)
        .ok()
        .and_then(|s| s.split_once(':'))
    else {
        return false;
    };
    user == "piulink-prelogin"
        && bool::from(subtle::ConstantTimeEq::ct_eq(
            pass.as_bytes(),
            expected.as_bytes(),
        ))
}

fn authenticated(header: &str, state: &Value) -> bool {
    let Some(token) = header.strip_prefix("Basic ") else {
        return false;
    };
    let Ok(raw) = Base64::decode_vec(token) else {
        return false;
    };
    let raw = Zeroizing::new(raw);
    let Some((user, pass)) = std::str::from_utf8(&raw)
        .ok()
        .and_then(|s| s.split_once(':'))
    else {
        return false;
    };
    admin_password::matches(state, user, pass)
}

const LIMIT: usize = 12288;
fn line<R: BufRead>(input: &mut R, left: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    input.take(left as u64).read_until(b'\n', &mut bytes)?;
    ensure!(bytes.ends_with(b"\r\n"), "incomplete HTTP line");
    Ok(bytes)
}
fn read_body<R: BufRead>(
    input: &mut R,
    length: Option<&str>,
    encoding: Option<&str>,
) -> Result<Zeroizing<Vec<u8>>> {
    let mut body = Zeroizing::new(Vec::with_capacity(LIMIT));
    transfer_body(input, length, encoding, LIMIT, &mut *body)?;
    Ok(body)
}

fn read_body_limited<R: BufRead>(
    input: &mut R,
    length: Option<&str>,
    encoding: Option<&str>,
    limit: usize,
) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    transfer_body(input, length, encoding, limit, &mut body)?;
    Ok(body)
}

fn transfer_body<R: BufRead>(
    input: &mut R,
    length: Option<&str>,
    encoding: Option<&str>,
    limit: usize,
    destination: &mut impl Write,
) -> Result<()> {
    if let Some(length) = length {
        ensure!(encoding.is_none(), "conflicting framing");
        let n = length.parse::<usize>()?;
        ensure!(n <= limit, "oversized request");
        ensure!(io::copy(&mut input.take(n as u64), destination)? == n as u64, "incomplete body");
        return Ok(());
    }
    ensure!(
        encoding.is_some_and(|v| v.eq_ignore_ascii_case("chunked")),
        "missing body length"
    );
    let mut written = 0;
    let mut remaining = limit * 2;
    loop {
        let header = line(input, remaining.min(96))?;
        remaining -= header.len();
        let n = usize::from_str_radix(std::str::from_utf8(&header[..header.len() - 2])?, 16)?;
        ensure!(n <= limit - written, "oversized request");
        if n == 0 {
            ensure!(line(input, 2)? == b"\r\n", "unexpected trailers");
            return Ok(());
        }
        ensure!(io::copy(&mut input.take(n as u64), destination)? == n as u64, "incomplete chunk");
        written += n;
        ensure!(line(input, 2)? == b"\r\n", "invalid chunk");
    }
}

fn change_clients(host: &Host, change: paired_clients::Change<'_>) -> Result<Value> {
    let gate = host.gate.as_ref().context("device access is unavailable")?;
    // Serialize revocation with launch's owner check and session registration.
    let mut grants = gate.0.lock().unwrap();
    let clear = matches!(change, paired_clients::Change::Clear);
    let result = host.identity.change_clients(change)?;
    if clear || !result.revoked.is_empty() {
        let digests: Vec<[u8; 32]> = result.revoked.iter()
            .map(|cert| Sha256::digest(cert.as_ref()).into())
            .collect();
        let revoked = |owner: &[u8; 32]| clear || digests.contains(owner);
        if grants.permit.as_ref().is_some_and(|p| revoked(&p.owner)) {
            grants.permit = None;
        }
        if grants.display.as_ref().is_some_and(|lease| revoked(&lease.owner)) {
            grants.display = None;
        }
        host.sessions.stop_clients(|owner| clear || result.revoked.iter().any(|cert| cert.as_ref() == owner));
    }
    Ok(json!({"status":result.found}))
}

enum Body {
    Json { value: Value, deny_frames: bool },
    Png(Arc<[u8]>),
    Text(String),
}

struct Response(u16, Body);

pub enum CredentialMode {
    Standalone,
    Managed { vault: WindowsVault, installed: bool },
}

impl CredentialMode {
    fn vault(&self) -> Option<&WindowsVault> {
        match self {
            Self::Standalone => None,
            Self::Managed { vault, .. } => Some(vault),
        }
    }
}

impl From<(u16, Value)> for Response {
    fn from((status, body): (u16, Value)) -> Self {
        Self(status, Body::Json { value: body, deny_frames: false })
    }
}

fn handle<R: BufRead>(
    host: &Host,
    tokens: &csrf::Tokens,
    r: &mut R,
    restart: &mut bool,
    credentials: &CredentialMode,
) -> Result<Response> {
    let mut data = Zeroizing::new(Vec::new());
    loop {
        let next = line(r, 16384 - data.len())?;
        data.extend_from_slice(&next);
        if next == b"\r\n" {
            break;
        }
    }
    let mut headers = [httparse::EMPTY_HEADER; 40];
    let mut req = httparse::Request::new(&mut headers);
    ensure!(req.parse(&data)?.is_complete(), "incomplete headers");
    let raw_target = req.path.unwrap_or_default();
    let (route_path, query) = raw_target.split_once('?').unwrap_or((raw_target, ""));
    let req_path = (!route_path.is_empty()).then_some(route_path);
    let field = |name: &str| -> Result<Option<&str>> {
        let mut matches = req
            .headers
            .iter()
            .filter(|h| h.name.eq_ignore_ascii_case(name));
        let first = matches.next();
        ensure!(matches.next().is_none(), "duplicate header");
        Ok(first
            .map(|h| std::str::from_utf8(h.value))
            .transpose()?
            .map(str::trim))
    };
    let upload_cover = req.method == Some("POST") && req_path == Some("/api/covers/upload");
    let cover_limit = crate::app_catalog::cover_upload::MAX_REQUEST;
    let discard_cover_body = |input: &mut R| -> Result<()> {
        // Drain valid framing before closing a rejected Windows TLS connection.
        // The bounded discard does not retain unauthorized payloads in memory.
        transfer_body(input, field("Content-Length")?, field("Transfer-Encoding")?, cover_limit, &mut io::sink())
    };
    let change_password = req.method == Some("POST") && req_path == Some("/api/password");
    let csrf_token = req.method == Some("GET") && req_path == Some("/api/csrf-token");
    if host.gate.is_none() && !csrf_token {
        return Ok((404, json!({"status":false})).into());
    }
    let password_body = change_password
        .then(|| read_body(r, field("Content-Length")?, field("Transfer-Encoding")?));
    let save_app = req.method == Some("POST") && req_path == Some("/api/apps");
    let save_config = req.method == Some("POST") && req_path == Some("/api/config");
    let restart_route = req.method == Some("POST") && req_path == Some("/api/restart");
    let client_change = req_path.filter(|path| req.method == Some("POST") &&
        matches!(*path, "/api/clients/update" | "/api/clients/unpair" | "/api/clients/unpair-all"));
    let clear_clients = client_change == Some("/api/clients/unpair-all");
    let reset_display = req.method == Some("POST") && req_path == Some("/api/reset-display-device-persistence");
    let install_gamepad_driver = req.method == Some("POST") && req_path == Some("/api/vigembus/install");
    // Consume known, bounded management bodies before closing rejected connections.
    let body = (save_app || save_config || restart_route || client_change.is_some()).then(|| {
        let length = field("Content-Length")?;
        let encoding = field("Transfer-Encoding")?;
        if (clear_clients || restart_route) && length.is_none() && encoding.is_none() {
            Ok(Zeroizing::new(Vec::new()))
        } else {
            read_body(r, length, encoding)
        }
    });
    if install_gamepad_driver {
        let length = field("Content-Length")?;
        let encoding = field("Transfer-Encoding")?;
        if length.is_some() || encoding.is_some() {
            transfer_body(r, length, encoding, 4096, &mut io::sink())?;
        }
    }
    let state = host.identity.admin_state(credentials.vault())?;
    let auth_header = field("Authorization")?.unwrap_or("");
    if !prelogin_token_authenticated(auth_header) && !authenticated(auth_header, &state) {
        if upload_cover {
            let _ = discard_cover_body(r);
        }
        return Ok((401, json!({"status":false})).into());
    }
    let origins_allowed = || -> Result<bool> {
        Ok(csrf::allowed_origins(host.port + 1, field("Origin")?, field("Referer")?))
    };
    let mutation_rejection = || -> Result<Option<Response>> {
        if !origins_allowed()? {
            return Ok(Some((403, json!({"status":false})).into()));
        }
        if let Some(token) = field("X-CSRF-Token")? {
            if let Err(error) = tokens.verify(csrf::scope(&state), token) {
                let value = json!({"status":false,"status_code":400,"error":error.message()});
                return Ok(Some(Response(400, Body::Json { value, deny_frames: true })));
            }
        }
        Ok(None)
    };
    if req.method == Some("POST") && req_path == Some("/api/piulink/virtual-display") {
        if let Some(rejection) = mutation_rejection()? { return Ok(rejection); }
        admin_password::require_json(field("Content-Type")?)?;
        let body = read_body_limited(r, field("Content-Length")?, field("Transfer-Encoding")?, 512)?;
        let request = serde_json::from_slice(&body)?;
        let result = change_owned_display(host, &request);
        let (status, value) = match result {
            Ok(state) => (200, json!({"status":true,"available":state.available(),"enabled":state.enabled()})),
            Err(error) => {
                eprintln!("Owned virtual display: {error:#}");
                (409, json!({"status":false,"error":"managed_virtual_display_unavailable"}))
            }
        };
        return Ok(Response(status, Body::Json { value, deny_frames: true }));
    }
    if install_gamepad_driver {
        if let Some(rejection) = mutation_rejection()? {
            return Ok(rejection);
        }
        if field("X-CSRF-Token")?.is_none() {
            let value = json!({"status":false,"status_code":400,"error":"Missing CSRF token"});
            return Ok(Response(400, Body::Json { value, deny_frames: true }));
        }
        let value = crate::vigembus_install::install();
        return Ok(Response(200, Body::Json { value, deny_frames: true }));
    }
    if let Some(body) = password_body {
        if let Some(rejection) = mutation_rejection()? {
            return Ok(rejection);
        }
        if matches!(credentials, CredentialMode::Managed { installed: false, .. }) {
            let value = json!({"status":false,"status_code":409,"error":"Managed credentials require the installed Host"});
            return Ok(Response(409, Body::Json { value, deny_frames: true }));
        }
        let result = (|| -> Result<()> {
            admin_password::require_json(field("Content-Type")?)?;
            let change = admin_password::Change::parse(&body?)?;
            let salt = csrf::random_alphabet::<16>()?;
            host.identity.change_password(&state, &change, std::str::from_utf8(&*salt)?, credentials.vault())
        })();
        let (status, value) = match result {
            Ok(()) => (200, json!({"status":true})),
            Err(error) => (400, json!({"status":false,"status_code":400,"error":error.to_string()})),
        };
        return Ok(Response(status, Body::Json { value, deny_frames: true }));
    }
    if req.method == Some("GET") {
        if route_path == "/api/logs" {
            return Ok(Response(200, Body::Text(host.sessions.diagnostics().snapshot())));
        }
        if route_path == "/api/browse" {
            let (status, value) = crate::admin_browse::response(query);
            return Ok(Response(status, Body::Json { value, deny_frames: true }));
        }
        if let Some(index) = req_path.and_then(|path| path.strip_prefix("/api/covers/"))
            .filter(|index| !index.is_empty() && index.bytes().all(|byte| byte.is_ascii_digit()))
        {
            return Ok(match host.catalog.cover(index) {
                Ok(Some(bytes)) => Response(200, Body::Png(bytes)),
                Ok(None) => (404, json!({"status":false,"status_code":404,"error":"Cover image not found"})).into(),
                Err(error) => (400, json!({"status":false,"status_code":400,"error":error.to_string()})).into(),
            });
        }
        return Ok(match req_path {
            Some("/api/csrf-token") => {
                if !origins_allowed()? {
                    return Ok((403, json!({"status":false})).into());
                }
                let token = tokens.issue(csrf::scope(&state))?;
                let value = json!({"csrf_token":token});
                return Ok(Response(200, Body::Json { value, deny_frames: true }));
            }
            Some("/api/piulink/state") => {
                let (current_app, playing) = host.sessions.status();
                (
                    200,
                    json!({"activeStreams":playing,"currentApplicationId":current_app.unwrap_or(0),
                    "liveVideoResize":true,"liveVideoFrameRate":true,"perSessionCaptureOutput":true,"liveDisplayInventory":true,"displays":crate::display::management_displays()}),
                )
            }
            Some("/api/config") if host.sessions.is_stopping() => {
                (503, json!({"status":false,"error":"restarting"}))
            }
            Some("/api/config") => (200, host.catalog.configuration()?),
            Some("/api/configLocale") => (200, json!({"status":true,"locale":host.catalog.locale})),
            Some("/api/vigembus/status") => (200, crate::vigembus_status::status()),
            Some("/api/apps") => match host.catalog.management() {
                Ok(value) => (200, value),
                Err(error) => (400, json!({"status":false,"status_code":400,"error":error.to_string()})),
            },
            Some("/api/clients/list") => (200, crate::paired_clients::list(&state)?),
            _ => (404, json!({"status":false})),
        }.into());
    }
    if upload_cover {
        if let Some(rejection) = mutation_rejection()? {
            let _ = discard_cover_body(r);
            return Ok(rejection);
        }
        let result = (|| -> Result<Value> {
            let body = read_body_limited(
                r,
                field("Content-Length")?,
                field("Transfer-Encoding")?,
                cover_limit,
            )?;
            ensure!(
                field("Content-Type")?
                    .and_then(|value| value.split(';').next())
                    .is_some_and(|value| value.trim().eq_ignore_ascii_case("application/json")),
                "expected application/json"
            );
            let data = serde_json::from_slice(&body).context("Invalid cover request")?;
            let path = host.catalog.upload_cover(&data)?;
            Ok(json!({"status":true,"path":path}))
        })();
        let (status, value) = match result {
            Ok(value) => (200, value),
            Err(error) => (400, json!({"status":false,"status_code":400,"error":error.to_string()})),
        };
        return Ok(Response(status, Body::Json { value, deny_frames: true }));
    }
    if reset_display {
        let length = field("Content-Length")?;
        let encoding = field("Transfer-Encoding")?;
        if length.is_some() || encoding.is_some() {
            transfer_body(r, length, encoding, 4096, &mut io::sink())?;
        }
        if let Some(rejection) = mutation_rejection()? {
            return Ok(rejection);
        }
        let gate = host.gate.as_ref().context("device access is unavailable")?;
        // Serialize with launch and restart. A reservation or prepared display
        // may belong to the caller and is left intact.
        let _grants = gate.0.lock().unwrap();
        let status = host.sessions.can_save_configuration()
            && crate::display_persistence::reset(host.identity.profile()).is_ok();
        return Ok((200, json!({"status":status})).into());
    }
    let close_app = req.method == Some("POST") && req_path == Some("/api/apps/close");
    let delete_app = req_path
        .filter(|_| req.method == Some("DELETE"))
        .and_then(|path| path.strip_prefix("/api/apps/"))
        .filter(|index| !index.is_empty() && index.bytes().all(|byte| byte.is_ascii_digit()));
    if close_app || save_app || save_config || restart_route || delete_app.is_some() || client_change.is_some() {
        if close_app {
            let length = field("Content-Length")?;
            let encoding = field("Transfer-Encoding")?;
            if length.is_some() || encoding.is_some() {
                read_body(r, length, encoding)?;
            }
        }
        if let Some(rejection) = mutation_rejection()? {
            return Ok(rejection);
        }
        if restart_route {
            body.context("missing restart request")??;
            let gate = host.gate.as_ref().context("device access is unavailable")?;
            let _grants = gate.0.lock().unwrap();
            *restart = host.sessions.begin_restart();
            return Ok(if *restart {
                (200, json!({"status":true}))
            } else {
                (409, json!({"status":false}))
            }.into());
        }
        if close_app {
            return Ok(if host.sessions.close_retained() {
                (200, json!({"status":true}))
            } else { (409, json!({"status":false})) }.into());
        }
        let result = (|| -> Result<Value> {
            if clear_clients {
                body.context("missing pairing request")??;
                return change_clients(host, paired_clients::Change::Clear);
            }
            if let Some(index) = delete_app {
                let index = index.parse::<i32>().context("invalid application index")? as usize;
                host.catalog.change(Change::Delete(index))?;
                Ok(json!({"status":true,"result":format!("application {index} deleted")}))
            } else {
                ensure!(
                    field("Content-Type")?
                        .and_then(|value| value.split(';').next())
                        .is_some_and(|value| value.trim().eq_ignore_ascii_case("application/json")),
                    "expected application/json"
                );
                let data: Value = serde_json::from_slice(&body.context("missing JSON request")??)?;
                if let Some(path) = client_change {
                    ensure!(data.is_object(), "expected a pairing request");
                    let uuid = match data.get("uuid") {
                        Some(value) => value.as_str().context("invalid pairing UUID")?,
                        None => "",
                    };
                    let change = if path == "/api/clients/update" {
                        let enable = match data.get("enabled") {
                            Some(value) => value.as_bool().context("invalid enabled setting")?,
                            None => true,
                        };
                        paired_clients::Change::Enable(uuid, enable)
                    } else {
                        paired_clients::Change::Remove(uuid)
                    };
                    change_clients(host, change)
                } else if save_config {
                    let gate = host.gate.as_ref().context("device access is unavailable")?;
                    let _grants = gate.0.lock().unwrap();
                    if !host.sessions.can_save_configuration() {
                        return Ok(json!({"status":false}));
                    }
                    host.catalog.save_configuration(&data)?;
                    Ok(json!({"status":true}))
                } else {
                    host.catalog.change(Change::Save(data))?;
                    Ok(json!({"status":true}))
                }
            }
        })();
        return Ok(match result {
            Ok(response) if save_config && response["status"] == false => (409, response),
            Ok(response) => (200, response),
            Err(error) => (400, json!({"status":false,"status_code":400,"error":error.to_string()})),
        }.into());
    }
    if req.method != Some("POST")
        || !matches!(
            req_path,
            Some("/api/piulink/device-access" | "/api/piulink/prepared")
        )
    {
        return Ok((404, json!({"status":false})).into());
    }
    let data = read_body(
        r,
        field("Content-Length")?,
        field("Transfer-Encoding")?,
    )?;
    if let Some(rejection) = mutation_rejection()? {
        return Ok(rejection);
    }
    let obj: Value = serde_json::from_slice(&data)?;
    let get = |k: &str| obj[k].as_str().context("missing device-access field");
    let gate = host.gate.as_ref().context("device access is unavailable")?;
    if req_path == Some("/api/piulink/prepared") {
        let owner = digest(obj["owner"].as_str().context("missing owner")?)?;
        if obj["action"] == "check-live-session" {
            let id = get("requestId")?;
            let active = host.sessions.with_live_capture(id, &owner, |_| Ok(())).is_ok();
            return Ok((if active { 200 } else { 409 }, json!({"status":active})).into());
        }
        if matches!(obj["action"].as_str(), Some("video-size" | "resize-video")) {
            let id = get("requestId")?;
            let number = |key: &str| -> Result<u32> {
                Ok(match obj.get(key) {
                    None => 0,
                    Some(value) => value.as_u64().context("invalid video mode field")?.try_into()?,
                })
            };
            let (width, height, fps) = host.sessions.with_live_capture(id, &owner, |live| {
                if obj["action"] == "resize-video" {
                    live.resize(number("width")?, number("height")?, number("fps")?)
                } else {
                    live.video_size()
                }
            })?;
            return Ok((200, json!({"status":true,"width":width,"height":height,"fps":fps})).into());
        }
        if obj["action"] == "capture" {
            let id = get("requestId")?;
            let output = get("output")?;
            let number = |key: &str| -> Result<u32> {
                Ok(match obj.get(key) {
                    None => 0,
                    Some(value) => value.as_u64().context("invalid video mode field")?.try_into()?,
                })
            };
            let width = number("width")?;
            let height = number("height")?;
            let fps = number("fps")?;
            ensure!(
                obj["ready"] == true && id.len() == 36 && !output.is_empty() && output.len() <= 64,
                "invalid capture request"
            );
            let (enc_width, enc_height, enc_fps) = host.sessions.with_live_capture(id, &owner, |live| {
                crate::display::output_index(output)?;
                live.select_with_mode(output, width, height, fps)
            })?;
            return Ok((
                200,
                json!({
                    "status": true,
                    "output": output,
                    "width": enc_width,
                    "height": enc_height,
                    "fps": enc_fps
                }),
            )
                .into());
        } else {
            gate.prepare(&obj, || host.sessions.display_busy(&owner))?;
        }
        return Ok((
            200,
            json!({"status":true,"output":obj["output"].as_str().unwrap_or("")}),
        ).into());
    }
    match get("action")? {
        "arm" => gate.arm(
            get("requestId")?,
            digest(get("owner")?)?,
            get("address")?.parse()?,
        )?,
        "revoke" => gate.revoke(
            obj["owner"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(digest)
                .transpose()?,
        ),
        "enroll" => {
            let name = get("name")?;
            let pem = get("certificate")?;
            ensure!(
                !name.is_empty() && name.len() <= 320 && pem.len() <= 8192,
                "invalid device"
            );
            ensure!(
                <[u8; 32]>::from(Sha256::digest(certificate(pem.as_bytes())?))
                    == digest(get("owner")?)?,
                "certificate mismatch"
            );
            host.identity.authorize_named(pem, name)?;
        }
        _ => return Ok((400, json!({"status":false})).into()),
    }
    Ok((200, json!({"status":true})).into())
}

fn serve_connection(
    host: &Host,
    socket: std::net::TcpStream,
    tls: Arc<rustls::ServerConfig>,
    tokens: &csrf::Tokens,
    credentials: &CredentialMode,
    restart: &mut bool,
) -> Result<()> {
    socket.set_read_timeout(Some(Duration::from_secs(4)))?;
    socket.set_write_timeout(Some(Duration::from_secs(4)))?;
    let connection = ServerConnection::new(tls)?;
    let mut stream = StreamOwned::new(connection, socket);
    let Response(code, response) = if host.sessions.is_stopping() {
        (503, json!({"status": false, "error": "restarting"})).into()
    } else {
        handle(host, tokens, &mut BufReader::new(&mut stream), restart, credentials)
            .unwrap_or_else(|_| (400, json!({"status": false})).into())
    };
    let reason = match code {
        200 => "OK",
        401 => "Unauthorized",
        403 => "Forbidden",
        409 => "Conflict",
        404 => "Not Found",
        503 => "Service Unavailable",
        _ => "Bad Request",
    };
    let json;
    let no_frames = "X-Frame-Options: DENY\r\nContent-Security-Policy: frame-ancestors 'none';\r\n";
    let (content_type, framing, body): (&str, &str, &[u8]) = match &response {
        Body::Json { value, deny_frames } => {
            json = value.to_string();
            ("application/json", if *deny_frames { no_frames } else { "" }, json.as_bytes())
        }
        Body::Png(bytes) => ("image/png", no_frames, bytes),
        Body::Text(text) => ("text/plain", no_frames, text.as_bytes()),
    };
    write!(stream, "HTTP/1.1 {code} {reason}\r\nContent-Length: {}\r\nContent-Type: {content_type}\r\n{framing}Cache-Control: no-store\r\nConnection: close\r\n\r\n", body.len())?;
    stream.write_all(body)?;
    stream.conn.send_close_notify();
    stream.flush()?;
    Ok(())
}

pub fn start(host: Arc<Host>, listener: TcpListener, credentials: CredentialMode) -> Result<()> {
    ensure!(
        listener.local_addr()?.ip() == std::net::Ipv4Addr::LOCALHOST,
        "management requires IPv4 loopback"
    );
    let tls = host.identity.admin_tls()?;
    thread::Builder::new().name("piulink-local-admin".into()).spawn(move || {
        let workers = Arc::new(AtomicUsize::new(0));
        let tokens = Arc::new(csrf::Tokens::default());
        let credentials = Arc::new(credentials);
        for socket in listener.incoming().flatten() {
            if host.sessions.is_stopping() {
                break;
            }
            if workers.fetch_add(1, Ordering::Relaxed) >= 16 {
                workers.fetch_sub(1, Ordering::Relaxed);
                continue;
            }
            let host = host.clone();
            let tls = tls.clone();
            let workers = workers.clone();
            let tokens = tokens.clone();
            let credentials = credentials.clone();
            thread::spawn(move || {
            let mut restart = false;
            let result = serve_connection(&host, socket, tls, &tokens, &credentials, &mut restart);
            if result.is_err() {eprintln!("Local management connection closed");}
            workers.fetch_sub(1, Ordering::Relaxed);
            if restart { host.shutdown(0); }
            });
        }
    })?;
    Ok(())
}
#[cfg(test)]
#[path = "tests/admin_managed_wire.rs"]
mod managed_wire;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn launch_requires_exact_certificate_address_and_single_use_id() {
        let gate = Gate::default();
        let id = uuid::Uuid::new_v4().to_string();
        let peer = "192.0.2.3".parse().unwrap();
        gate.arm(&id, Sha256::digest(b"paired").into(), peer)
            .unwrap();
        let mode = String::from("1280x720x30");
        let attempt = |cert: &[u8], source, requested: Option<&String>| {
            gate.launch(Some(&id), cert, source, requested, |_| ())
                .is_some()
        };
        assert!(!attempt(b"paired", peer, Some(&mode)));
        let mut display = json!({"requestId":id,"owner":hex::encode(Sha256::digest(b"paired")),"mode":mode,"ready":false});
        gate.prepare(&display, || false).unwrap();
        assert!(!attempt(b"paired", peer, Some(&mode)));
        display["ready"] = json!(true);
        gate.prepare(&display, || false).unwrap();
        assert!(!attempt(b"paired", peer, None));
        assert!(!attempt(b"other", peer, Some(&mode)));
        assert!(!attempt(
            b"paired",
            "192.0.2.4".parse().unwrap(),
            Some(&mode)
        ));
        assert!(attempt(b"paired", peer, Some(&mode)));
        assert!(!attempt(b"paired", peer, Some(&mode)));
        let scope = "fe80::4%11".parse().unwrap();
        gate.arm(&id, Sha256::digest(b"paired").into(), scope)
            .unwrap();
        gate.prepare(&display, || false).unwrap();
        assert!(!attempt(
            b"paired",
            "fe80::4%12".parse().unwrap(),
            Some(&mode)
        ));
        assert!(attempt(b"paired", scope, Some(&mode)));
    }
    #[test]
    fn launch_matches_uppercase_uuid_from_ios_clients() {
        let gate = Gate::default();
        let lower = uuid::Uuid::new_v4().to_string();
        let upper = lower.to_ascii_uppercase();
        let peer = "192.0.2.3".parse().unwrap();
        let mode = String::from("1920x1080x60");
        gate.arm(&lower, Sha256::digest(b"ios").into(), peer)
            .unwrap();
        let display = json!({"requestId": lower, "owner": hex::encode(Sha256::digest(b"ios")), "mode": mode, "ready": true});
        gate.prepare(&display, || false).unwrap();
        assert!(gate
            .launch(Some(&upper), b"ios", peer, Some(&mode), |_| ())
            .is_some());
    }
    #[test]
    fn accepts_chunked_dotnet_json_and_checks_body_limits() {
        assert_eq!(
            &*read_body(&mut &b"2\r\n{}\r\n0\r\n\r\n"[..], None, Some("chunked")).unwrap(),
            b"{}"
        );
        assert!(read_body(&mut &b""[..], Some("15000"), None).is_err());
        assert!(read_body(&mut &b""[..], Some("2"), Some("chunked")).is_err());
    }
    #[test]
    fn prelogin_admin_token_requires_profile_override_and_exact_secret() {
        let token = "a".repeat(64);
        let auth = format!(
            "Basic {}",
            Base64::encode_string(format!("piulink-prelogin:{token}").as_bytes())
        );
        std::env::set_var("PIULINK_PRELOGIN_ADMIN_TOKEN", &token);
        std::env::remove_var("PIULINK_PROFILE_LOCALAPPDATA");
        assert!(!prelogin_token_authenticated(&auth));
        std::env::set_var("PIULINK_PROFILE_LOCALAPPDATA", r"C:\Users\QA\AppData\Local");
        assert!(prelogin_token_authenticated(&auth));
        let wrong = format!(
            "Basic {}",
            Base64::encode_string(b"piulink-prelogin:wrong-secret-0000000000000000000000")
        );
        assert!(!prelogin_token_authenticated(&wrong));
        std::env::remove_var("PIULINK_PRELOGIN_ADMIN_TOKEN");
        std::env::remove_var("PIULINK_PROFILE_LOCALAPPDATA");
    }
}
