use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};
use uuid::Uuid;

use super::{
    cancelled,
    display::{self, Inventory, Lease, Mode},
    pipe::EnginePipe,
};

const FIRST_TOKEN: i32 = 1000;
const LIMIT: usize = 128 * 1024;

pub(super) struct Coordinator<'a> {
    lease: &'a Lease<'a>,
    initial_attempted: bool,
    next: i32,
    entries: BTreeMap<i32, Entry>,
}

#[derive(Clone)]
enum Entry {
    Capture { id: String, key: String },
    Desktop { mode: Mode, key: String },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct State {
    outputs: Option<Vec<Output>>,
    encoded_video: Option<Mode>,
    capture_desktop: Option<Desktop>,
    virtual_desktop: Option<Desktop>,
}

#[derive(Deserialize)]
struct Output {
    key: Option<String>,
    capture: bool,
    active: bool,
    name: Option<String>,
    #[serde(rename = "virtual")]
    is_virtual: bool,
}

#[derive(Deserialize)]
struct Desktop {
    key: String,
    current: Mode,
    modes: Vec<Mode>,
}

struct Capture<'a> {
    id: &'a str,
    key: &'a str,
    name: &'a str,
    index: u32,
    current: bool,
}

impl<'a> Coordinator<'a> {
    pub fn new(lease: &'a Lease<'a>) -> Self {
        Self {
            lease,
            initial_attempted: false,
            next: FIRST_TOKEN,
            entries: BTreeMap::new(),
        }
    }

    pub fn handle(
        &mut self,
        pipe: &mut EnginePipe,
        request: i32,
        menu: bool,
        cancel: &AtomicBool,
    ) -> Result<(), String> {
        if request == -1 || (menu && !self.initial_attempted) {
            self.initial_attempted = true;
            let loaded = self.refresh(pipe, cancel)?;
            if request == -1 {
                return acknowledge(pipe, if loaded { -1 } else { 0 }, cancel);
            }
        }
        if request == 0 {
            return Ok(());
        }
        let result = self.apply(request, cancel);
        if menu && (result.is_ok() || request >= FIRST_TOKEN) {
            self.refresh(pipe, cancel)?;
        }
        let code = match result {
            Ok(fps) => fps
                .filter(|fps| (15..=240).contains(fps))
                .map_or(-1, i32::from),
            Err(_) => 0,
        };
        acknowledge(pipe, code, cancel)
    }

    fn refresh(&mut self, pipe: &mut EnginePipe, cancel: &AtomicBool) -> Result<bool, String> {
        cancelled(cancel)?;
        let deadline = Instant::now() + Duration::from_secs(8);
        let data = self.snapshot(deadline, cancel);
        let loaded = data.is_ok();
        let (state, inventory) = match data {
            Ok(pair) => pair,
            Err(_) => {
                self.entries.clear();
                pipe.send(
                    &json!({ "protocolVersion": 1, "command": "displayMenuSnapshot", "data": "" }),
                    cancel,
                )?;
                return Ok(false);
            }
        };
        let mut captures = live_captures(&state, &inventory);
        captures.sort_by_key(|capture| !capture.current);
        self.entries.clear();
        let mut rows = Vec::new();
        for capture in captures.into_iter().take(32) {
            let title = title(&format!(
                "{}. {}",
                u64::from(capture.index) + 1,
                capture.name
            ));
            self.add(
                &mut rows,
                1,
                title,
                capture.current,
                Entry::Capture {
                    id: capture.id.into(),
                    key: capture.key.into(),
                },
            )?;
        }
        if let Some((desktop, encoded)) = live_desktop(&state) {
            let mut modes = modes(desktop);
            modes.sort_by_key(|mode| *mode != desktop.current);
            for mode in modes.into_iter().take(96) {
                let active = mode == desktop.current && same_size(mode, encoded);
                let title = if mode.fps == 0 {
                    format!("{} × {}", mode.width, mode.height)
                } else {
                    format!("{} × {} · {} Hz", mode.width, mode.height, mode.fps)
                };
                self.add(
                    &mut rows,
                    2,
                    title,
                    active,
                    Entry::Desktop {
                        mode,
                        key: desktop.key.clone(),
                    },
                )?;
            }
        }
        pipe.send(&json!({ "protocolVersion": 1, "command": "displayMenuSnapshot", "data": rows.join(";") }), cancel)?;
        Ok(loaded)
    }

    fn add(
        &mut self,
        rows: &mut Vec<String>,
        kind: u8,
        title: String,
        current: bool,
        entry: Entry,
    ) -> Result<(), String> {
        let id = self.next;
        self.next = self
            .next
            .checked_add(1)
            .ok_or("串流控制菜单已达到会话限制。")?;
        let hex: String = title.bytes().map(|byte| format!("{byte:02X}")).collect();
        rows.push(format!("{id},{kind},{},{hex}", u8::from(current)));
        self.entries.insert(id, entry);
        Ok(())
    }

    fn snapshot(
        &self,
        deadline: Instant,
        cancel: &AtomicBool,
    ) -> Result<(State, Inventory), String> {
        let state = self.request(json!({ "action": "list" }), deadline, cancel)?;
        let inventory = Inventory::read(self.lease.host, self.lease.port, deadline, cancel)?;
        Ok((state, inventory))
    }

    fn request(
        &self,
        mut payload: Value,
        deadline: Instant,
        cancel: &AtomicBool,
    ) -> Result<State, String> {
        payload["sessionId"] = Value::String(self.lease.id.clone());
        let response = display::post(
            self.lease,
            "/v1/displays/session",
            &payload,
            LIMIT,
            deadline,
            Some(cancel),
        )?;
        display::check_status(response.status)?;
        display::parse(&response.body)
    }

    fn apply(&self, request: i32, cancel: &AtomicBool) -> Result<Option<u16>, String> {
        cancelled(cancel)?;
        let deadline = Instant::now() + Duration::from_secs(12);
        let state = self.request(json!({ "action": "list" }), deadline, cancel)?;
        let invalid = || "当前采集屏设置已改变，请刷新后重试。".to_owned();
        if request >= FIRST_TOKEN {
            match self.entries.get(&request).ok_or_else(invalid)? {
                Entry::Capture { id, key } => {
                    let inventory =
                        Inventory::read(self.lease.host, self.lease.port, deadline, cancel)?;
                    let selected = live_captures(&state, &inventory)
                        .into_iter()
                        .find(|capture| same(capture.id, id) && same(capture.key, key))
                        .ok_or_else(invalid)?;
                    if selected.current {
                        return Ok(state
                            .encoded_video
                            .filter(|mode| mode.encoded())
                            .map(|mode| mode.fps));
                    }
                    cancelled(cancel)?;
                    let change =
                        self.request(json!({ "action": "capture", "key": id }), deadline, cancel)?;
                    if !active_capture(&change).is_some_and(|capture| {
                        capture
                            .key
                            .as_deref()
                            .is_some_and(|observed| same(observed, key))
                    }) {
                        return Err("主机没有确认切换到所选显示器。".into());
                    }
                    return Ok(change
                        .encoded_video
                        .filter(|mode| mode.encoded())
                        .map(|mode| mode.fps));
                }
                Entry::Desktop { mode, key } => {
                    let (desktop, encoded) = live_desktop(&state).ok_or_else(invalid)?;
                    if !same(&desktop.key, key) || !modes(desktop).contains(mode) {
                        return Err(invalid());
                    }
                    if desktop.current == *mode && same_size(encoded, *mode) {
                        return Ok(Some(encoded.fps));
                    }
                    let action = if state.capture_desktop.is_some() {
                        "resize-display-stream"
                    } else {
                        "resize-stream"
                    };
                    cancelled(cancel)?;
                    let change = self.request(json!({ "action": action, "key": key, "width": mode.width, "height": mode.height }), deadline, cancel)?;
                    let (after, encoded) = live_desktop(&change).ok_or_else(invalid)?;
                    if !same(&after.key, key)
                        || after.current != *mode
                        || !same_size(encoded, *mode)
                    {
                        return Err("主机没有确认桌面与串流均已应用所选分辨率。".into());
                    }
                    return Ok(Some(encoded.fps));
                }
            }
        }
        let current = state
            .encoded_video
            .filter(|mode| mode.encoded())
            .ok_or_else(invalid)?;
        let key = active_capture(&state)
            .and_then(|capture| capture.key.as_deref())
            .ok_or_else(invalid)?;
        let target = stream_mode(current, request)?;
        if current == target {
            return Ok(Some(current.fps));
        }
        cancelled(cancel)?;
        let after = self.request(
            json!({ "action": "stream-mode", "key": key,
            "width": target.width, "height": target.height, "fps": target.fps }),
            deadline,
            cancel,
        )?;
        if after.encoded_video != Some(target) {
            return Err("主机未确认串流分辨率与帧率。".into());
        }
        Ok(Some(target.fps))
    }
}

fn acknowledge(pipe: &mut EnginePipe, value: i32, cancel: &AtomicBool) -> Result<(), String> {
    pipe.send(
        &json!({ "protocolVersion": 1, "command": "displayModeResult", "value": value }),
        cancel,
    )
}

fn stream_mode(current: Mode, value: i32) -> Result<Mode, String> {
    let target = match value {
        24 | 30 | 45 | 60 | 90 | 120 | 144 | 165 => Mode {
            fps: value as u16,
            ..current
        },
        -1280 | -1920 | -2560 | -3840 => {
            let scale = f64::from(-value) / f64::from(current.width.max(current.height));
            Mode {
                width: 2 * (f64::from(current.width) * scale / 2.0).round() as u32,
                height: 2 * (f64::from(current.height) * scale / 2.0).round() as u32,
                ..current
            }
        }
        _ => return Err("播放器请求了不受支持的串流模式。".into()),
    };
    if target.encoded() {
        Ok(target)
    } else {
        Err("此分辨率超出当前串流画面的可用范围。".into())
    }
}

fn active_capture(state: &State) -> Option<&Output> {
    let outputs = state.outputs.as_ref()?;
    let mut active = outputs.iter().filter(|item| item.active && item.capture);
    let output = active.next()?;
    let key = output.key.as_deref().filter(|value| capture_key(value))?;
    (active.next().is_none()
        && outputs
            .iter()
            .filter(|item| item.key.as_deref().is_some_and(|value| same(value, key)))
            .count()
            == 1)
        .then_some(output)
}

fn live_captures<'a>(state: &'a State, inventory: &'a Inventory) -> Vec<Capture<'a>> {
    if !inventory.live() || active_capture(state).is_none() {
        return Vec::new();
    }
    let Some(outputs) = &state.outputs else {
        return Vec::new();
    };
    let active: Vec<_> = outputs
        .iter()
        .filter(|item| item.active && item.key.as_deref().is_some_and(capture_key))
        .collect();
    let mut candidates = Vec::new();
    for output in &active {
        let Some(key) = &output.key else {
            continue;
        };
        if active
            .iter()
            .filter(|item| item.key.as_deref().is_some_and(|value| same(value, key)))
            .count()
            != 1
        {
            continue;
        }
        let unique_label = output
            .name
            .as_deref()
            .filter(|label| !label.trim().is_empty())
            .is_some_and(|name| {
                active
                    .iter()
                    .filter(|item| {
                        item.is_virtual == output.is_virtual
                            && item.name.as_deref().is_some_and(|label| same(label, name))
                    })
                    .count()
                    == 1
            });
        let mut matching = inventory.displays.iter().filter(|display| {
            display.is_virtual == output.is_virtual
                && if inventory.supports_session_output_keys {
                    display
                        .session_output_key
                        .as_deref()
                        .is_some_and(|candidate| same(candidate, key))
                } else {
                    unique_label
                        && output
                            .name
                            .as_deref()
                            .is_some_and(|label| same(label, &display.name))
                }
        });
        if let (Some(display), None) = (matching.next(), matching.next()) {
            if display.width.is_some_and(|width| width > 0)
                && display.height.is_some_and(|height| height > 0)
                && selectable_device_id(&display.device_id)
            {
                candidates.push(Capture {
                    id: &display.device_id,
                    key,
                    name: &display.name,
                    index: display.capture_index,
                    current: output.capture,
                });
            }
        }
    }
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for candidate in &candidates {
        *counts.entry(candidate.id.to_ascii_lowercase()).or_default() += 1;
    }
    candidates.retain(|capture| counts.get(&capture.id.to_ascii_lowercase()) == Some(&1));
    candidates
}

fn live_desktop(state: &State) -> Option<(&Desktop, Mode)> {
    let capture = active_capture(state)?;
    let key = capture.key.as_deref()?;
    let encoded = state.encoded_video.filter(|mode| mode.encoded())?;
    let desktop = state.capture_desktop.as_ref().or_else(|| {
        capture
            .is_virtual
            .then_some(state.virtual_desktop.as_ref())
            .flatten()
    })?;
    if desktop.current.width == 0
        || desktop.current.height == 0
        || desktop.modes.is_empty()
        || !same(&desktop.key, key)
    {
        return None;
    }
    Some((desktop, encoded))
}

fn modes(desktop: &Desktop) -> Vec<Mode> {
    desktop
        .modes
        .iter()
        .copied()
        .filter(|mode| {
            (320..=8192).contains(&mode.width)
                && (240..=8192).contains(&mode.height)
                && mode.width % 2 == 0
                && mode.height % 2 == 0
                && mode.fps == desktop.current.fps
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn selectable_device_id(value: &str) -> bool {
    Uuid::parse_str(value).is_ok() || value.strip_prefix("macos:").is_some_and(|id| {
        id.parse::<u32>().is_ok_and(|number| number != 0 && number.to_string() == id)
    })
}

fn capture_key(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn same(left: &str, right: &str) -> bool {
    left.eq_ignore_ascii_case(right)
}

fn same_size(left: Mode, right: Mode) -> bool {
    (left.width, left.height) == (right.width, right.height)
}

fn title(value: &str) -> String {
    let mut result = String::new();
    for ch in value.chars().filter(|ch| {
        !ch.is_control()
            && !matches!(*ch,
        '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{FEFF}')
    }) {
        if result.len() + ch.len_utf8() > 160 {
            break;
        }
        result.push(ch);
    }
    let result = result.trim().to_owned();
    if result.is_empty() {
        "Display".into()
    } else {
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_mode_resize_preserves_portrait_aspect_and_supports_confirmed_rates() {
        let current = Mode {
            width: 1080,
            height: 1920,
            fps: 60,
        };
        let changed = stream_mode(current, -2560).unwrap();
        assert_eq!(
            (changed.width, changed.height, changed.fps),
            (1440, 2560, 60)
        );
        assert_eq!(stream_mode(current, 90).unwrap().fps, 90);
        assert!(stream_mode(current, 91).is_err());
    }
}
