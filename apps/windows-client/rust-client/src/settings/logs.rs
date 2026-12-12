use super::system::{self, valid_three_part};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};
use time::{format_description::well_known::Rfc3339, OffsetDateTime};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
};

const LOG_LIMIT: u64 = 256 * 1024;
const SEGMENT_LIMIT: u64 = 8 * 1024 * 1024;
const RETENTION: Duration = Duration::from_secs(3 * 24 * 60 * 60);
const DIAGNOSTIC_EVENTS: &str = include_str!("../../../../../services/diagnostics/events.txt");
const ENDPOINT: &str = "https://atipiu.org:8443/piulink/v1/diagnostics";

pub(super) fn directory() -> Result<PathBuf, String> {
    Ok(system::local_app_data()?
        .join("ATIPiu Labs")
        .join("PiuLink Client")
        .join("logs"))
}

pub(super) fn record(code: &str) {
    if !allowed_code(code) {
        return;
    }
    let _ = record_inner(code);
}

fn record_inner(code: &str) -> Result<(), String> {
    let directory = directory()?;
    create_log_directory(&directory)?;
    let now = OffsetDateTime::now_utc();
    let stem = format!(
        "piulink-client-{:04}{:02}{:02}-rust",
        now.year(),
        u8::from(now.month()),
        now.day()
    );
    let timestamp = now.format(&Rfc3339).map_err(|_| "无法格式化日志时间。")?;
    let row = serde_json::json!({
        "ts": timestamp, "level": if code == "app.error" || code.starts_with("connect.") { "ERR" } else { "INFO" },
        "event": code, "module": "native-client"
    }).to_string() + "\r\n";
    for segment in 0..32 {
        let path = directory.join(format!("{stem}-{segment:02}.jsonl"));
        if fs::symlink_metadata(&path).is_ok_and(|metadata| !plain(&metadata)) {
            continue;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .open(&path)
            .map_err(io_error)?;
        if file.metadata().map_err(io_error)?.len() < SEGMENT_LIMIT {
            file.write_all(row.as_bytes()).map_err(io_error)?;
            break;
        }
    }
    if code == "app.start" {
        let now = SystemTime::now();
        let mut total = 0;
        for (modified, size, path) in files(&directory)? {
            total += size;
            if total > 48 * 1024 * 1024
                || now
                    .duration_since(modified)
                    .is_ok_and(|age| age > RETENTION)
            {
                let _ = fs::remove_file(path);
            }
        }
    }
    Ok(())
}

pub(super) fn create_log_directory(path: &Path) -> Result<(), String> {
    for ancestor in path.ancestors() {
        match fs::symlink_metadata(ancestor) {
            Ok(metadata) if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 => {
                return Err("日志路径包含 Windows 链接，无法安全访问。".into());
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(io_error(error)),
        }
    }
    fs::create_dir_all(path).map_err(io_error)
}

fn plain(metadata: &fs::Metadata) -> bool {
    metadata.is_file() && metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
}

fn files(directory: &Path) -> Result<Vec<(SystemTime, u64, PathBuf)>, String> {
    if !directory.exists() {
        return Ok(Vec::new());
    }
    create_log_directory(directory)?;
    let mut list: Vec<_> = fs::read_dir(directory)
        .map_err(io_error)?
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_str().is_some_and(is_log_name))
        .filter_map(|entry| {
            let metadata = fs::symlink_metadata(entry.path()).ok()?;
            plain(&metadata).then_some((metadata.modified().ok()?, metadata.len(), entry.path()))
        })
        .collect();
    list.sort_by_key(|(modified, _, path)| (std::cmp::Reverse(*modified), path.clone()));
    Ok(list)
}

fn is_log_name(name: &str) -> bool {
    name.starts_with("piulink-client-") && name.ends_with(".jsonl")
}

pub(super) fn recent() -> Result<String, String> {
    let directory = directory()?;
    let mut limited = LOG_LIMIT;
    let mut sections = Vec::new();
    for (_, _, path) in files(&directory)? {
        if limited == 0 {
            break;
        }
        let (tail, consumed) = tail(&path, limited)?;
        limited = limited.saturating_sub(consumed);
        let heading = path.file_name().unwrap_or_default().to_string_lossy();
        sections.push(format!(
            "{heading}\r\n{}",
            tail.replace("\r\n", "\n").replace('\n', "\r\n")
        ));
    }
    sections.reverse();
    Ok(sections.join("\r\n\r\n"))
}

pub(super) fn clear() -> Result<(), String> {
    for (_, _, path) in files(&directory()?)? {
        fs::remove_file(path).map_err(io_error)?;
    }
    Ok(())
}

fn tail(path: &Path, limit: u64) -> Result<(String, u64), String> {
    let mut file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .open(path)
        .map_err(io_error)?;
    let size = file.metadata().map_err(io_error)?.len();
    let start = size.saturating_sub(limit);
    file.seek(SeekFrom::Start(start)).map_err(io_error)?;
    let mut content = Vec::new();
    file.take(limit)
        .read_to_end(&mut content)
        .map_err(io_error)?;
    let slice = if start > 0 {
        content
            .iter()
            .position(|&byte| byte == b'\n')
            .map_or(&[][..], |index| &content[index + 1..])
    } else {
        &content
    };
    Ok((
        String::from_utf8_lossy(slice).into_owned(),
        content.len() as u64,
    ))
}

fn allowed_code(code: &str) -> bool {
    DIAGNOSTIC_EVENTS.lines().any(|item| item == code)
}

#[derive(Debug, Serialize)]
struct Event {
    time: i64,
    code: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    value: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<u16>,
    #[serde(rename = "elapsedMs", skip_serializing_if = "Option::is_none")]
    elapsed_ms: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    symbol: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    build: Option<String>,
}

impl Event {
    fn basic(time: i64, code: String) -> Self {
        Self {
            time,
            code,
            reason: None,
            value: None,
            port: None,
            status: None,
            elapsed_ms: None,
            symbol: None,
            build: None,
        }
    }
}

#[derive(Deserialize)]
struct LegacyLog<'a> {
    ts: &'a str,
    event: &'a str,
}

fn project(line: &str) -> Option<Event> {
    let parsed: LegacyLog<'_> = serde_json::from_str(line.trim_start_matches('\u{feff}')).ok()?;
    let time = OffsetDateTime::parse(parsed.ts, &Rfc3339)
        .ok()?
        .unix_timestamp();
    let code = if allowed_code(parsed.event) {
        parsed.event
    } else {
        "app.event"
    };
    Some(Event::basic(time, code.into()))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SavedEvent {
    time: i64,
    code: String,
    reason: Option<String>,
    value: Option<i32>,
    port: Option<u16>,
    status: Option<u16>,
    elapsed_ms: Option<u32>,
    symbol: Option<String>,
    build: Option<String>,
}

fn existing_events(path: &Path, limit: u64) -> Vec<SavedEvent> {
    if !fs::symlink_metadata(path).is_ok_and(|metadata| plain(&metadata) && metadata.len() <= limit)
    {
        return Vec::new();
    }
    let mut data = Vec::new();
    if File::open(path)
        .and_then(|file| file.take(limit + 1).read_to_end(&mut data))
        .is_err()
        || data.len() as u64 > limit
    {
        return Vec::new();
    }
    serde_json::from_slice(&data).unwrap_or_default()
}

fn collect() -> Result<Vec<Event>, String> {
    let directory = directory()?;
    let mut recent = VecDeque::new();
    let files = files(&directory)?;
    for (_, _, path) in files.into_iter().take(2).rev() {
        for line in tail(&path, 65536)?.0.lines() {
            if let Some(event) = project(line) {
                if recent.len() == 20 {
                    recent.pop_front();
                }
                recent.push_back(event);
            }
        }
    }
    let mut events: Vec<_> = recent.into();
    let connections = existing_events(&directory.join("diagnostic-connections.json"), 4096);
    let limit = connections.len().saturating_sub(8);
    for item in connections.into_iter().skip(limit) {
        let Some(reason) = item.reason.filter(|reason| {
            matches!(
                reason.as_str(),
                "timeout"
                    | "tls"
                    | "dns"
                    | "refused"
                    | "offline"
                    | "unreachable"
                    | "unknown"
                    | "invalid"
                    | "protocol"
                    | "rejected"
            )
        }) else {
            continue;
        };
        if !item.code.starts_with("connect.") || !allowed_code(&item.code) {
            continue;
        }
        let mut event = Event::basic(item.time, item.code);
        event.reason = Some(reason);
        event.value = item.value;
        event.port = item.port.filter(|&port| port > 0);
        event.status = item.status.filter(|status| (100..=599).contains(status));
        event.elapsed_ms = item.elapsed_ms.filter(|&value| value <= 86400000);
        events.push(event);
    }
    for item in existing_events(&directory.join("diagnostic-crash.json"), 24000)
        .into_iter()
        .take(40)
    {
        if !matches!(item.code.as_str(), "crash.exception" | "crash.frame")
            || item.symbol.as_ref().is_some_and(|text| !symbol(text))
            || item
                .build
                .as_ref()
                .is_some_and(|text| !valid_three_part(text))
        {
            continue;
        }
        let mut event = Event::basic(item.time, item.code);
        event.symbol = item.symbol;
        event.build = item.build;
        event.value = item.value;
        events.push(event);
    }
    Ok(events)
}

fn symbol(text: &str) -> bool {
    let mut bytes = text.bytes();
    (1..=159).contains(&text.len())
        && bytes
            .next()
            .is_some_and(|byte| byte.is_ascii_alphabetic() || b"_$".contains(&byte))
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || b"_.$".contains(&byte))
}

fn clean_redacted_line(text: &str, redact_next: &mut bool) -> String {
    let mut out = String::with_capacity(text.len());
    for (idx, word) in text.split_whitespace().enumerate() {
        if idx > 0 {
            out.push(' ');
        }
        let lower = word.to_ascii_lowercase();
        let redacted = if *redact_next {
            *redact_next = false;
            Some("[redacted]")
        } else if lower.starts_with("piulink://")
            || lower.starts_with("http://")
            || lower.starts_with("https://")
        {
            Some("[url]")
        } else if is_user_path(word, &lower) {
            Some("[path]")
        } else if is_secret_kv(&lower) {
            *redact_next = lower.ends_with(['=', ':']);
            Some("[redacted]")
        } else if is_ip_token(word) {
            Some("[ip]")
        } else {
            None
        };
        if let Some(tag) = redacted {
            out.push_str(tag);
        } else {
            out.push_str(word);
        }
    }
    out
}

fn is_user_path(word: &str, lower: &str) -> bool {
    let win_user = lower.len() > 10
        && lower.as_bytes()[0].is_ascii_alphabetic()
        && lower.as_bytes()[1] == b':'
        && (lower[2..].starts_with(r"\users\") || lower[2..].starts_with("/users/"));
    let unix_user = lower.starts_with("/users/") || lower.starts_with("/home/");
    win_user || unix_user || word.starts_with(r"\\")
}

fn is_secret_kv(lower: &str) -> bool {
    const KEYS: [&str; 5] = ["password", "passwd", "secret", "token", "pin"];
    let Some((k, _)) = lower.split_once(['=', ':']) else {
        return false;
    };
    KEYS
            .iter()
            .any(|needle| k == *needle || k.ends_with(needle))
}

fn is_ip_token(word: &str) -> bool {
    let trimmed = word.trim_matches(|c: char| matches!(c, '(' | ')' | ',' | ';' | '"' | '\''));
    if trimmed.is_empty() {
        return false;
    }
    if let Some(inner) = trimmed.strip_prefix('[') {
        if let Some((addr, _)) = inner.split_once(']') {
            return addr.contains(':');
        }
    }
    let host = trimmed.split(':').next().unwrap_or(trimmed);
    let octets: Vec<&str> = host.split('.').collect();
    if octets.len() == 4
        && octets
            .iter()
            .all(|part| !part.is_empty() && part.len() <= 3 && part.bytes().all(|b| b.is_ascii_digit()))
    {
        return true;
    }
    trimmed.bytes().filter(|&b| b == b':').count() >= 2
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_hexdigit() || matches!(b, b':' | b'.' | b'%'))
}

pub(super) fn sanitize_app_only_description(input: &str) -> String {
    let mut redact_next = false;
    input
        .lines()
        .map(|line| clean_redacted_line(line, &mut redact_next))
        .collect::<Vec<_>>()
        .join("\n")
}

fn description(input: &str) -> Result<Option<String>, String> {
    let cleaned = sanitize_app_only_description(&input.replace("\r\n", "\n").replace('\r', "\n"));
    let trimmed = cleaned.trim();
    if trimmed.encode_utf16().count() > 500
        || trimmed
            .chars()
            .any(|value| value.is_control() && !matches!(value, '\n' | '\t'))
    {
        return Err("请将问题描述控制在 500 字以内，并删除不可显示的字符。".into());
    }
    Ok((!trimmed.is_empty()).then(|| trimmed.to_owned()))
}

pub(super) fn device_summary() -> String {
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(0);
    let (w, h) = unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN,
        };
        (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN))
    };
    let summary = format!(
        "[env: Windows {} | {}C | {}x{}]",
        std::env::consts::ARCH,
        cores,
        w,
        h
    );
    summary.chars().filter(|c| !c.is_control()).take(120).collect()
}

fn attach_device_summary(user: Option<String>) -> String {
    let env = device_summary();
    let Some(text) = user.filter(|value| !value.is_empty()) else {
        return env;
    };
    let env_units = env.encode_utf16().count() + 1;
    let budget = 500usize.saturating_sub(env_units);
    if budget == 0 {
        return env;
    }
    let mut kept = String::new();
    let mut used = 0;
    for ch in text.chars() {
        let len = ch.len_utf16();
        if used + len > budget {
            break;
        }
        kept.push(ch);
        used += len;
    }
    format!("{kept}\n{env}")
}

pub(super) fn recent_events_json() -> Vec<serde_json::Value> {
    collect()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|item| serde_json::to_value(item).ok())
        .collect()
}

pub(super) fn build_report_value(version: &str, input: &str) -> Result<serde_json::Value, String> {
    let described = attach_device_summary(description(input)?);
    if !valid_three_part(version) {
        return Err("无法读取用于诊断的安装版本。".into());
    }
    let events = collect()?;
    if events.is_empty() {
        return Err("没有可上传的诊断记录。".into());
    }
    Ok(serde_json::json!({
        "schema": 1, "platform": "windows-client", "version": version, "description": described, "events": events,
    }))
}

pub(super) fn preview_json(version: &str, input: &str) -> Result<String, String> {
    let payload = build_report_value(version, input)?;
    serde_json::to_string_pretty(&payload).map_err(|_| "无法生成诊断摘要。".into())
}

pub(super) fn upload(version: &str, input: &str) -> Result<String, String> {
    let payload = build_report_value(version, input)?;
    upload_value(&payload, ENDPOINT)
}

pub(super) fn upload_preview(preview: &str) -> Result<String, String> {
    let payload: serde_json::Value = serde_json::from_str(preview).map_err(|_| "诊断预览已失效，请重新预览。")?;
    upload_value(&payload, ENDPOINT)
}

fn upload_value(payload: &serde_json::Value, endpoint: &str) -> Result<String, String> {
    let data = serde_json::to_vec(payload).map_err(|_| "无法生成诊断摘要。")?;
    if data.len() > 16384 {
        return Err("摘要超出上传大小限制。".into());
    }
    let config = ureq::Agent::config_builder()
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(18)))
        .build();
    let http: ureq::Agent = config.into();
    let mut response = http
        .post(endpoint)
        .header("Content-Type", "application/json")
        .send(data.as_slice())
        .map_err(|_| "无法连接诊断服务器。")?;
    match response.status().as_u16() {
        429 => return Err("提交过于频繁，请稍后重试。".into()),
        201 => {}
        _ => return Err("服务器未确认接收，请稍后重试。".into()),
    }
    let mut receipt = String::new();
    response
        .body_mut()
        .as_reader()
        .take(21)
        .read_to_string(&mut receipt)
        .map_err(io_error)?;
    if receipt.len() != 20
        || !receipt
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err("服务器回执无效。".into());
    }
    Ok(receipt)
}

fn io_error(error: io::Error) -> String {
    format!("无法读写诊断文件（{error}）。")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirmed_report_is_the_payload_on_the_wire() {
        use std::io::{BufRead, BufReader};
        use std::net::TcpListener;
        let server = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let endpoint = format!("http://{}", server.local_addr().unwrap());
        let approved = serde_json::json!({"description":"reviewed", "events":[{"code":"app.event"}]});
        let expected = approved.clone();
        let fixture = std::thread::spawn(move || {
            let (mut stream, _) = server.accept().unwrap();
            let mut reader = BufReader::new(&stream);
            let mut length = None;
            loop {
                let mut line = String::new();
                assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                if line == "\r\n" { break; }
                if let Some((name, value)) = line.split_once(':') {
                    if name.eq_ignore_ascii_case("Content-Length") { length = value.trim().parse::<usize>().ok(); }
                }
            }
            let mut bytes = vec![0; length.unwrap()];
            reader.read_exact(&mut bytes).unwrap();
            assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(), expected);
            stream.write_all(b"HTTP/1.1 201 Created\r\nContent-Length: 20\r\n\r\n00112233445566778899").unwrap();
        });
        assert_eq!(upload_value(&approved, &endpoint).unwrap(), "00112233445566778899");
        fixture.join().unwrap();
    }

    #[test]
    fn diagnostic_projection_does_not_copy_private_log_fields() {
        let event = project(r#"{"ts":"2026-11-20T14:22:41.9040000+08:00","event":"connect.auth","message":"private data","fields":{"ip":"192.0.2.12"}}"#).unwrap();
        assert_eq!(event.code, "connect.auth");
        let message = serde_json::to_string(&event).unwrap();
        assert!(!message.contains("message"));
        assert!(!message.contains("192.0"));
    }

    #[test]
    fn upload_description_preserves_text_and_bounds_windows_characters() {
        assert_eq!(description("  A\r\nB  ").unwrap().as_deref(), Some("A\nB"));
        assert!(description(&"🧪".repeat(251)).is_err());
        assert!(description("a\u{7}").is_err());
        assert!(valid_three_part("0.2.236"));
        assert!(!valid_three_part("0.2.236-alpha"));
    }

    #[test]
    fn sanitize_app_only_description_redacts_ips_urls_paths_and_secrets() {
        let raw = r"connect failed 192.168.1.40:48989 via piulink://join#secret and C:\Users\Alice\test.txt token=abc123 [fe80::1]:48989";
        let sanitized = sanitize_app_only_description(raw);
        assert!(!sanitized.contains("192.168.1.40"));
        assert!(!sanitized.contains("piulink://"));
        assert!(!sanitized.contains("Alice"));
        assert!(!sanitized.contains("abc123"));
        assert_eq!(sanitize_app_only_description("password: example token=\nexample2"), "[redacted] [redacted] [redacted]\n[redacted]");
        assert!(!sanitized.contains("fe80::1"));
        assert!(sanitized.contains("[ip]"));
        assert!(sanitized.contains("[url]"));
        assert!(sanitized.contains("[path]"));
        assert!(sanitized.contains("[redacted]"));
    }
}
