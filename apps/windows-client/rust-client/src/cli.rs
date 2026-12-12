use crate::{
    commands::{Action, Answer, Backend, Prompt, Reply, StreamSettings},
    devices::{self, cli as profiles, Endpoint, Invite},
    invite, native_session, settings, stream,
};
use serde::Serialize;
use serde_json::json;
use std::{
    fmt,
    io::{self, BufRead, Write},
    path::PathBuf,
    process::ExitCode,
    str::FromStr,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};
use uuid::Uuid;
use windows_sys::Win32::System::Console::{
    GetConsoleMode, GetStdHandle, SetConsoleCtrlHandler, CTRL_BREAK_EVENT, CTRL_C_EVENT,
    STD_INPUT_HANDLE,
};
use zeroize::Zeroizing;

const HELP: &str = "PiuLink Client CLI for Windows

    piulink hosts [--json]                   List saved Host profiles
    piulink discover [--json]                Find Hosts on the local network
    piulink probe <host> [--json]            Check whether the streaming port responds
    piulink apps <host> [--json]             Read the paired Host's application list
    piulink displays <host> [--json]         Read the paired Host's available displays
    piulink stream <host> <app> [options]    Open a stream and wait for the window to close
    piulink quit <host>                      Close the current Host application
    piulink wake <host> [mac]                Send a Wake-on-LAN packet
    piulink diagnose [--json] [--upload] [--dry-run] [--yes] [--description TEXT]
                                             Inspect anonymized app-only diagnostics (stateless)
    piulink upload-logs [--json] [--dry-run] [--yes] [--description TEXT]
                                             Preview and upload app-only diagnostics with consent

    <host> accepts a saved name, profile ID, network address, or quoted Host invitation.
    Stream options override the saved profile for this run.
      --resolution WIDTHxHEIGHT   --fps NUMBER   --bitrate KBPS   --display-id ID
      --display-mode windowed|fullscreen|borderless
      --auto-bitrate balanced|stable|quality";
const USAGE: &str = "Invalid command or arguments. Run piulink --help.";
const PROBE_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_TARGET_BYTES: usize = 16 * 1024;
static CANCEL: AtomicBool = AtomicBool::new(false);

#[derive(Serialize)]
struct DiscoveredHost<'a> {
    name: &'a str,
    address: &'a str,
}

#[derive(Debug)]
enum Error {
    Usage(String),
    Operation(String),
    Cancelled,
}

impl From<String> for Error {
    fn from(error: String) -> Self {
        Self::Operation(error)
    }
}

impl From<profiles::Error> for Error {
    fn from(error: profiles::Error) -> Self {
        match error {
            profiles::Error::Usage(message) => Self::Usage(message),
            profiles::Error::Operation(message) => Self::Operation(message),
        }
    }
}

unsafe extern "system" fn console_event(event: u32) -> i32 {
    if matches!(event, CTRL_C_EVENT | CTRL_BREAK_EVENT) {
        CANCEL.store(true, Ordering::Release);
        1
    } else {
        0
    }
}

pub(crate) fn run() -> ExitCode {
    unsafe { SetConsoleCtrlHandler(Some(console_event), 1) };
    let args = std::env::args_os()
        .skip(1)
        .map(|arg| arg.into_string().map_err(|_| Error::Usage(USAGE.into())))
        .collect::<Result<Vec<_>, _>>();
    let code = match args.and_then(|args| execute(&args, &CANCEL)) {
        _ if CANCEL.load(Ordering::Acquire) => 130,
        Ok(code) => code,
        Err(Error::Cancelled) => 130,
        Err(Error::Usage(message)) => {
            eprintln!("{message}");
            64
        }
        Err(Error::Operation(message)) => {
            eprintln!("{message}");
            1
        }
    };
    unsafe { SetConsoleCtrlHandler(Some(console_event), 0) };
    ExitCode::from(code)
}

fn execute(args: &[String], cancel: &AtomicBool) -> Result<u8, Error> {
    let mut command: Vec<_> = args.iter().map(String::as_str).collect();
    let json_output = command.last() == Some(&"--json");
    if json_output {
        command.pop();
    }
    match command.as_slice() {
        [] | ["-h" | "--help" | "help"] if !json_output => outln(format_args!("{HELP}"))?,
        ["hosts"] => {
            let items = profiles::hosts()?;
            print_list(&items, json_output, "No saved Hosts.", |host| {
                outln(format_args!("{}\t{}\t{}", host.name, host.address, host.id,))
            })?;
        }
        ["discover"] => match Backend::call(Action::Discover, cancel, |_, _| {})? {
            Reply::Discovered(devices) => {
                let items: Vec<_> = devices
                    .iter()
                    .map(|host| DiscoveredHost {
                        name: &host.name,
                        address: &host.address,
                    })
                    .collect();
                print_list(&items, json_output, "No Hosts discovered.", |host| {
                    outln(format_args!("{}\t{}", host.name, host.address,))
                })?;
            }
            Reply::Cancelled => return Err(Error::Cancelled),
            _ => {
                return Err(Error::Operation(
                    "Host discovery returned an invalid result.".into(),
                ))
            }
        },
        ["save-host", name, "--target-stdin"] if json_output => {
            save_host(name, cancel)?;
        }
        ["remove-host", id] if json_output => {
            let id = profile_id(id)?;
            profiles::remove(id, cancel)?;
            print_json(&json!({"removed": id.to_string()}))?;
        }
        ["configure-host", id, options @ ..] if json_output => {
            let id = profile_id(id)?;
            let current = profiles::configure(id, cancel, |saved| {
                let settings = saved.stream_settings.clone().unwrap_or_default();
                let display = saved.display_id.clone();
                let (settings, display, _) = stream_options(settings, display, options)?;
                Ok((settings, display))
            })?;
            print_json(&json!({
                "id": id.to_string(),
                "name": current.name,
                "address": current.address,
                "displayId": current.display_id,
                "streamSettings": current.stream_settings,
            }))?;
        }
        ["probe", target] => return probe(profiles::target(target)?, json_output, cancel),
        ["apps", target] => {
            let (address, _route) = resolve(profiles::target(target)?, cancel)?;
            let items: Vec<_> = native_session::apps(&address, cancel)?
                .into_iter()
                .map(|app| app.name)
                .collect();
            print_list(&items, json_output, "No applications published.", |name| {
                outln(format_args!("{name}"))
            })?;
        }
        ["displays", target] => {
            let (address, route) = resolve(profiles::target(target)?, cancel)?;
            let forwarded = route.as_ref().and_then(invite::Route::forwarded_companion_port);
            let inventory = stream::display_inventory(&address, forwarded, cancel)?;
            if json_output {
                print_json(&inventory.cli_json())?;
            } else {
                for display in inventory.displays {
                    let kind = if display.is_virtual {
                        "virtual"
                    } else {
                        "physical"
                    };
                    outln(format_args!(
                        "{}\t{kind}\t{}",
                        display.name, display.device_id
                    ))?;
                }
            }
        }
        ["stream", target, app, options @ ..] if !json_output => {
            play(profiles::target(target)?, app, options, cancel)?;
        }
        ["quit", target] if !json_output => {
            let (address, _route) = resolve(profiles::target(target)?, cancel)?;
            native_session::quit(&address, cancel)?;
            outln(format_args!("Host application closed."))?;
        }
        ["wake", target, options @ ..] if !json_output && options.len() <= 1 => {
            profiles::wake(profiles::target(target)?, options.first().copied(), cancel)?;
            outln(format_args!("Wake-on-LAN packet sent."))?;
        }
        ["diagnose", options @ ..] => {
            return diagnose(options, json_output, cancel);
        }
        ["upload-logs", options @ ..] => {
            return upload_logs(options, json_output);
        }
        _ => return Err(Error::Usage(USAGE.into())),
    }
    Ok(0)
}

fn profile_id(input: &str) -> Result<Uuid, Error> {
    input.trim().parse().map_err(|_| Error::Usage(USAGE.into()))
}

fn resolve(
    target: profiles::Target,
    cancel: &AtomicBool,
) -> Result<(String, Option<invite::Route>), Error> {
    devices::resolve_metadata(target.metadata, cancel).map_err(Into::into)
}

fn save_host(name: &str, cancel: &AtomicBool) -> Result<(), Error> {
    if name.encode_utf16().count() > 128 {
        return Err(Error::Usage(
            "Supply a device name between 1 and 128 characters.".into(),
        ));
    }
    let name = devices::validate_name(name).map_err(Error::Usage)?;
    let target = protected_line(MAX_TARGET_BYTES, cancel)?
        .ok_or_else(|| Error::Usage("Supply a device address on standard input.".into()))?;
    let result = if target.contains("://") {
        Invite::parse(&target).map_err(Error::Usage)?;
        let route = invite::resolve(&target, "", cancel)?;
        devices::save_invite_route(name, &target, &route, cancel)
    } else {
        Endpoint::parse(&target).map_err(Error::Usage)?;
        devices::save(name, &target, cancel).map_err(devices::SaveError::message)
    };
    match result {
        Ok(Reply::Saved(device)) => print_json(&json!({
            "id": device.id,
            "name": device.name,
            "address": device.address,
        })),
        Ok(Reply::Cancelled) => Err(Error::Cancelled),
        Err(error) if error == devices::DUPLICATE_ADDRESS => Err(Error::Usage(error)),
        Err(error) => Err(Error::Operation(error)),
        _ => Err(Error::Operation(
            "Saving the Host returned an invalid result.".into(),
        )),
    }
}

fn probe(target: profiles::Target, json_output: bool, cancel: &AtomicBool) -> Result<u8, Error> {
    let (address, _route) = resolve(target, cancel)?;
    let endpoint = Endpoint::parse(&address)?;
    let (latency, detail) = match native_session::probe_port(&address, PROBE_TIMEOUT) {
        Ok(elapsed) => {
            let millis = (elapsed.as_secs_f64() * 1000.0).round().max(1.0);
            (
                Some(timespan(elapsed)),
                format!("Sunshine control port responded in {millis:.0} ms."),
            )
        }
        Err(error) => (
            None,
            format!(
                "Could not reach {}:{}: {error}",
                endpoint.host, endpoint.port
            ),
        ),
    };
    if cancel.load(Ordering::Acquire) {
        return Err(Error::Cancelled);
    }
    let reachable = latency.is_some();
    if json_output {
        print_json(&json!({
            "isReachable": reachable,
            "latency": latency,
            "detail": detail,
            "error": null,
        }))?;
    } else {
        outln(format_args!("{detail}"))?;
    }
    Ok(if reachable { 0 } else { 2 })
}

fn timespan(duration: Duration) -> String {
    let seconds = duration.as_secs();
    let text = format!(
        "{:02}:{:02}:{:02}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    );
    let fractional_ticks = duration.subsec_nanos() / 100;
    if fractional_ticks == 0 {
        text
    } else {
        format!("{text}.{fractional_ticks:07}")
    }
}

fn protected_line(limit: usize, cancel: &AtomicBool) -> Result<Option<Zeroizing<String>>, Error> {
    let (send, receive) = mpsc::sync_channel(1);
    thread::spawn(move || {
        let stdin = io::stdin();
        let _ = send.send(read_protected_line(stdin.lock(), limit));
    });
    loop {
        if cancel.load(Ordering::Acquire) {
            return Err(Error::Cancelled);
        }
        match receive.recv_timeout(Duration::from_millis(50)) {
            Ok(result) => return result,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(Error::Operation("Could not read standard input.".into()));
            }
        }
    }
}

fn read_protected_line(
    input: impl BufRead,
    limit: usize,
) -> Result<Option<Zeroizing<String>>, Error> {
    let mut bytes = Zeroizing::new(Vec::new());
    input
        .take((limit + 3) as u64)
        .read_until(b'\n', &mut bytes)
        .map_err(|_| Error::Operation("Could not read standard input.".into()))?;
    if bytes.is_empty() {
        return Ok(None);
    }
    let line = bytes.strip_suffix(b"\n").unwrap_or(&bytes);
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    if line.len() > limit {
        return Err(Error::Usage("The standard input value is too long.".into()));
    }
    let line = std::str::from_utf8(line)
        .map_err(|_| Error::Usage("The standard input value must be UTF-8.".into()))?;
    Ok(Some(Zeroizing::new(line.to_owned())))
}

fn play(
    target: profiles::Target,
    app: &str,
    options: &[&str],
    cancel: &AtomicBool,
) -> Result<(), Error> {
    let app = app.trim();
    if app.is_empty()
        || app.starts_with('-')
        || app.contains(['\0', '\r', '\n'])
        || app.len() > 1024
    {
        return Err(Error::Usage(
            "Supply an application name from piulink apps <host>.".into(),
        ));
    }
    let saved = target.device.as_ref();
    let profile = saved
        .and_then(|device| device.id.as_deref())
        .and_then(|id| id.parse::<Uuid>().ok());
    let label = saved.map(|device| device.name.clone());
    let settings = saved
        .and_then(|device| device.stream_settings.clone())
        .unwrap_or_default();
    let display = saved.and_then(|device| device.display_id.clone());
    let (settings, display, privacy) =
        stream_options(settings, display, options).map_err(Error::Usage)?;
    let route = if let Some(profile) = profile {
        devices::routes::resolve_for_stream(&profile.to_string(), cancel)?
    } else {
        let (address, tunnel) = resolve(target, cancel)?;
        devices::routes::StreamRoute {
            address,
            tunnel,
            expected_host: None,
            paired_peer: None,
            route_id: None,
        }
    };
    let address = &route.address;
    let one_time_requested = AtomicBool::new(false);
    eprintln!("Streaming {app} from {address}. Close the window or press Ctrl+C to disconnect.");
    match stream::run(
        stream::StreamRequest {
            address,
            app,
            app_id: None,
            display: display.as_deref(),
            settings: &settings,
            privacy,
            label: label.as_deref(),
            unlock_profile: profile,
            invite: route.tunnel.as_ref().map(stream::InviteAccess::from_route),
            auto_reconnect: false,
            report_route_failure: false,
            reconnect_to: None,
            expected_host: route.expected_host,
            paired_route: route.paired_peer.as_ref(),
            reconfigure: None,
            reconfigure_app_id: None,
            on_progress: &|_| {},
            on_frame: &|app, host| {
                if let Some(profile) = profile {
                    let _ =
                        crate::devices::record_activity(profile, route.route_id, host, app, cancel);
                }
            },
        },
        cancel,
        |prompt, sender| terminal_answer(prompt, sender, &one_time_requested),
    )? {
        Reply::StreamClosed => Ok(()),
        Reply::Cancelled => Err(Error::Cancelled),
        _ => Err(Error::Operation(
            "Streaming returned an invalid result.".into(),
        )),
    }
}

fn terminal_answer(prompt: Prompt, sender: mpsc::Sender<Answer>, one_time_requested: &AtomicBool) {
    let decision = match prompt.kind.as_str() {
        "compare" => {
            eprintln!("Verify this Host's identity in the PiuLink app before streaming from the command line.");
            "cancel"
        }
        "authorize"
            if prompt.status == "PasswordRequired"
                && !one_time_requested.swap(true, Ordering::AcqRel) =>
        {
            eprintln!("Requesting one-time approval on the Host.");
            "once"
        }
        "clipboard" => "clipboard",
        _ => "cancel",
    };
    let _ = sender.send(Answer {
        id: prompt.id,
        decision,
        password: None,
        sequence: None,
        text: None,
        applied: false,
    });
}

fn stream_options(
    mut settings: StreamSettings,
    mut display: Option<String>,
    options: &[&str],
) -> Result<(StreamSettings, Option<String>, bool), String> {
    let mut privacy = false;
    let pairs = options.chunks_exact(2);
    if !pairs.remainder().is_empty() {
        return Err("Every stream option requires a value. Run piulink --help.".into());
    }
    for pair in pairs {
        let (option, value) = (pair[0], pair[1]);
        match option {
            "--resolution" => settings.resolution = value.into(),
            "--fps" => settings.frames_per_second = number(value, option)?,
            "--bitrate" => {
                settings.bitrate_kbps = number(value, option)?;
                settings.auto_bitrate = false;
            }
            "--auto-bitrate" => {
                settings.auto_bitrate = true;
                settings.auto_bitrate_preference = value.into();
            }
            "--display-id" if !value.trim().is_empty() && !value.starts_with('-') => {
                display = Some(value.into());
            }
            "--display-mode" => settings.display_mode = value.into(),
            "--codec" => settings.video_codec = value.into(),
            "--hdr" => settings.enable_hdr = toggle(value)?,
            "--desktop-mouse" => settings.desktop_mouse_mode = toggle(value)?,
            "--audio" => settings.audio_configuration = value.into(),
            "--play-audio-on-host" => settings.play_audio_on_host = toggle(value)?,
            "--vsync" => settings.enable_vsync = toggle(value)?,
            "--clipboard" => settings.share_clipboard = toggle(value)?,
            "--privacy" => privacy = toggle(value)?,
            _ => {
                return Err(format!(
                    "Invalid stream option or value: {option}. Run piulink --help."
                ))
            }
        }
    }
    devices::validate_settings(&settings)?;
    settings.extras.validate()?;
    Ok((settings, display, privacy))
}

fn toggle(value: &str) -> Result<bool, String> {
    match value {
        "on" => Ok(true),
        "off" => Ok(false),
        _ => Err("Toggle values must be on or off.".into()),
    }
}

fn number<T: FromStr>(value: &str, option: &str) -> Result<T, String> {
    if value.bytes().all(|byte| byte.is_ascii_digit()) {
        if let Ok(number) = value.parse() {
            return Ok(number);
        }
    }
    Err(format!("{option} requires a whole number."))
}

fn print_list<T: Serialize>(
    items: &[T],
    json_output: bool,
    empty: &str,
    line: impl Fn(&T) -> Result<(), Error>,
) -> Result<(), Error> {
    if json_output {
        print_json(items)
    } else if items.is_empty() {
        outln(format_args!("{empty}"))
    } else {
        items.iter().try_for_each(line)
    }
}

fn print_json(value: &(impl Serialize + ?Sized)) -> Result<(), Error> {
    let mut stdout = io::stdout().lock();
    serde_json::to_writer_pretty(&mut stdout, value)
        .map_err(|error| Error::Operation(format!("Could not write JSON output ({error}).")))?;
    writeln!(stdout).map_err(output_error)
}

fn outln(args: fmt::Arguments<'_>) -> Result<(), Error> {
    writeln!(io::stdout().lock(), "{args}").map_err(output_error)
}

fn output_error(error: io::Error) -> Error {
    Error::Operation(format!("Could not write output ({error})."))
}

struct DiagFlags<'a> {
    json: bool,
    upload: bool,
    dry_run: bool,
    yes: bool,
    description: &'a str,
}

fn parse_diag_flags<'a>(
    options: &[&'a str],
    trailing_json: bool,
    allow_upload_flag: bool,
) -> Result<DiagFlags<'a>, Error> {
    let mut flags = DiagFlags {
        json: trailing_json,
        upload: !allow_upload_flag,
        dry_run: false,
        yes: false,
        description: "",
    };
    let mut i = 0;
    while i < options.len() {
        match options[i] {
            "--json" => flags.json = true,
            "--upload" if allow_upload_flag => flags.upload = true,
            "--dry-run" => flags.dry_run = true,
            "--yes" | "-y" => flags.yes = true,
            "--description" | "-d" => {
                i += 1;
                let Some(val) = options.get(i) else {
                    return Err(Error::Usage(
                        "Option --description requires a value.".into(),
                    ));
                };
                flags.description = val;
            }
            other => {
                return Err(Error::Usage(format!(
                    "Invalid option {other}. Run piulink --help."
                )));
            }
        }
        i += 1;
    }
    Ok(flags)
}

fn is_stdin_tty() -> bool {
    let handle = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
    if handle.is_null() {
        return false;
    }
    let mut mode = 0u32;
    unsafe { GetConsoleMode(handle, &mut mode) != 0 }
}

fn confirm_log_upload(preview_json: &str, assume_yes: bool) -> Result<bool, Error> {
    let mut err = io::stderr().lock();
    writeln!(
        err,
        "The upload includes app metadata, allowlisted events and your description. Review your description for private information."
    )
    .map_err(output_error)?;
    writeln!(err, "--- Sanitized Diagnostic Payload Preview ---").map_err(output_error)?;
    writeln!(err, "{preview_json}").map_err(output_error)?;
    writeln!(err, "--------------------------------------------").map_err(output_error)?;
    if assume_yes {
        return Ok(true);
    }
    if !is_stdin_tty() {
        return Err(Error::Operation(
            "User confirmation required before uploading diagnostic logs. Show the sanitized preview above to the user first, then confirm interactively or pass --yes after explicit user approval.".into(),
        ));
    }
    write!(
        err,
        "Allow uploading this app-only anonymized diagnostic log (no personal privacy data)? [y/N]: "
    )
    .map_err(output_error)?;
    err.flush().map_err(output_error)?;
    drop(err);
    let mut reply = String::new();
    io::stdin()
        .read_line(&mut reply)
        .map_err(|_| Error::Operation("Could not read confirmation input.".into()))?;
    Ok(matches!(
        reply.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}

fn exe_path() -> PathBuf {
    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("piulink.exe"))
}

fn diagnose(options: &[&str], trailing_json: bool, cancel: &AtomicBool) -> Result<u8, Error> {
    let flags = parse_diag_flags(options, trailing_json, true)?;
    let exe = exe_path();
    let version = settings::installed_version_label(&exe);
    let env = settings::diagnostic_env_summary();
    let saved_count = profiles::hosts().map(|list| list.len()).unwrap_or(0);
    let custom_port = crate::devices::custom_port();
    let events = settings::diagnostic_events_json();
    let local_host = match settings::query_local_access_summary(&exe, cancel) {
        settings::LocalHostPoll::Ready(summary) => json!({
            "installed": summary.installed,
            "ready": summary.ready,
            "enabled": summary.enabled,
        }),
        settings::LocalHostPoll::Offline(summary) => json!({
            "installed": summary.installed,
            "ready": false,
            "enabled": false,
        }),
        settings::LocalHostPoll::TransientBusy => json!({
            "installed": settings::local_host_installed(&exe),
            "ready": false,
            "enabled": false,
        }),
    };
    let report = json!({
        "schema": 1,
        "scope": "app-only",
        "version": version,
        "env": env,
        "savedHostCount": saved_count,
        "customPort": custom_port,
        "localHost": local_host,
        "recentEvents": events,
    });
    if flags.json {
        if !flags.upload && !flags.dry_run { print_json(&report)?; }
    } else {
        outln(format_args!("=== PiuLink Client App-Only Diagnostics ==="))?;
        outln(format_args!("Version: {} | {}", report["version"].as_str().unwrap_or(""), env))?;
        outln(format_args!(
            "Saved hosts: {saved_count} | Custom port: {}",
            custom_port.map_or_else(|| "default (48989)".to_string(), |p| p.to_string())
        ))?;
        outln(format_args!(
            "Local Host: installed={} ready={} inviteEnabled={}",
            report["localHost"]["installed"],
            report["localHost"]["ready"],
            report["localHost"]["enabled"]
        ))?;
        outln(format_args!("Recent sanitized events: {}", events.len()))?;
    }
    if flags.upload || flags.dry_run {
        return execute_consent_upload(&exe, flags.description, flags.yes, flags.dry_run, flags.json, Some(&report));
    }
    Ok(0)
}

fn upload_logs(options: &[&str], trailing_json: bool) -> Result<u8, Error> {
    let flags = parse_diag_flags(options, trailing_json, false)?;
    execute_consent_upload(&exe_path(), flags.description, flags.yes, flags.dry_run, flags.json, None)
}

fn execute_consent_upload(
    exe: &PathBuf,
    description: &str,
    assume_yes: bool,
    dry_run: bool,
    json_output: bool,
    report: Option<&serde_json::Value>,
) -> Result<u8, Error> {
    let write_result = |mut result: serde_json::Value| {
        if let Some(report) = report { result["report"] = report.clone(); }
        print_json(&result)
    };
    let preview = settings::preview_diagnostics_json(exe, description)?;
    if dry_run {
        if json_output {
            let payload: serde_json::Value = serde_json::from_str(&preview)
                .map_err(|e| Error::Operation(format!("Could not parse diagnostic preview ({e}).")))?;
            write_result(json!({
                "dryRun": true,
                "scope": "app-only",
                "privacyGuarantee": "Includes app metadata, allowlisted events and the description you provided. Review the description for private information before uploading.",
                "payload": payload,
            }))?;
        } else {
            outln(format_args!("Local preview. Review the description before uploading."))?;
            outln(format_args!("{preview}"))?;
        }
        return Ok(0);
    }
    let confirmed = match confirm_log_upload(&preview, assume_yes) {
        Ok(value) => value,
        Err(Error::Operation(msg)) if !assume_yes && !is_stdin_tty() => {
            eprintln!("{msg}");
            return Ok(2);
        }
        Err(err) => return Err(err),
    };
    if !confirmed {
        eprintln!("Diagnostic upload cancelled by user.");
        if json_output {
            write_result(json!({ "uploaded": false, "cancelled": true }))?;
        }
        return Ok(0);
    }
    let receipt = settings::upload_diagnostics(&preview)?;
    if json_output {
        write_result(json!({ "uploaded": true, "receipt": receipt }))?;
    } else {
        outln(format_args!("Uploaded app-only diagnostic report. Receipt ID: {receipt}"))?;
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_preserve_profile_and_apply_ordered_overrides() {
        let mut saved = StreamSettings::default();
        saved.extras.gather_windows = true;
        let (settings, display, privacy) = stream_options(
            saved,
            Some("physical".into()),
            &[
                "--bitrate",
                "15000",
                "--auto-bitrate",
                "stable",
                "--privacy",
                "on",
            ],
        )
        .unwrap();
        assert_eq!(settings.bitrate_kbps, 15000);
        assert!(settings.auto_bitrate && settings.extras.gather_windows && privacy);
        assert_eq!(settings.auto_bitrate_preference, "stable");
        assert_eq!(display.as_deref(), Some("physical"));
        assert!(stream_options(StreamSettings::default(), None, &["--fps", "+30"]).is_err());
    }

    #[test]
    fn protected_input_reads_one_bounded_utf8_line() {
        let pin = read_protected_line(&b"0024\r\ncancel\n"[..], 4)
            .unwrap()
            .unwrap();
        assert_eq!(pin.as_str(), "0024");
        assert!(read_protected_line(&b"00000\n"[..], 4).is_err());
        assert!(read_protected_line(&b""[..], 4).unwrap().is_none());
    }

    #[test]
    fn probe_latency_uses_the_windows_cli_timespan_format() {
        assert_eq!(timespan(Duration::from_micros(35_921)), "00:00:00.0359210");
        assert_eq!(timespan(Duration::from_secs(2)), "00:00:02");
    }
}
