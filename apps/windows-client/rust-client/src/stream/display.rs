use crate::{commands::StreamSettings, native_session::PairedHost};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::{cancelled, wait};

const STATE_LIMIT: usize = 128 * 1024;
const ERROR_LIMIT: usize = 4096;
const CONTENT: &[(&str, &str)] = &[("Content-Type", "application/json; charset=utf-8")];

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) struct Mode {
    pub width: u32,
    pub height: u32,
    pub fps: u16,
}

impl Mode {
    pub fn parse(settings: &StreamSettings) -> Result<Self, String> {
        let invalid = || "分辨率请使用 WIDTHxHEIGHT 格式，例如 1920x1080。".to_owned();
        let (width, height) = settings.resolution.split_once('x').ok_or_else(invalid)?;
        let dimension = |value: &str| {
            if value.starts_with('0') || !value.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(invalid());
            }
            value
                .parse::<u32>()
                .ok()
                .filter(|value| (100..=99999).contains(value))
                .ok_or_else(invalid)
        };
        if !(10..=480).contains(&settings.frames_per_second)
            || !(500..=500_000).contains(&settings.bitrate_kbps)
        {
            return Err("帧率须为 10–480，码率须为 500–500000 Kbps。".into());
        }
        Ok(Self {
            width: dimension(width)?,
            height: dimension(height)?,
            fps: settings.frames_per_second,
        })
    }

    pub fn encoded(self) -> bool {
        (320..=8192).contains(&self.width)
            && (240..=8192).contains(&self.height)
            && (15..=240).contains(&self.fps)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Inventory {
    pub displays: Vec<Display>,
    virtual_resolutions: Vec<Size>,
    virtual_refresh_rates: Vec<u16>,
    #[serde(default)]
    exclusive_display: bool,
    #[serde(default)]
    supports_display_scaling: bool,
    #[serde(default)]
    pub supports_session_displays: bool,
    #[serde(default)]
    pub supports_session_output_keys: bool,
    #[serde(default)]
    pub supports_virtual_desktop_resize: bool,
    #[serde(default)]
    pub supports_window_gathering: bool,
}

#[derive(Deserialize, PartialEq, Eq, Hash)]
struct Size {
    width: u32,
    height: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Display {
    pub device_id: String,
    #[serde(default, deserialize_with = "display_name")]
    pub name: String,
    pub capture_index: u32,
    pub is_primary: bool,
    pub is_virtual: bool,
    supports_exclusive_capture: Option<bool>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub session_output_key: Option<String>,
    #[serde(default)]
    is_selected: bool,
    modes: Option<Vec<Mode>>,
    scale_percent: Option<u16>,
    scale_options: Option<Vec<u16>>,
}

fn display_name<'de, D: serde::Deserializer<'de>>(input: D) -> Result<String, D::Error> {
    Option::<String>::deserialize(input).map(Option::unwrap_or_default)
}

impl Inventory {
    pub fn read(
        host: &PairedHost,
        port: u16,
        deadline: Instant,
        cancel: &AtomicBool,
    ) -> Result<Self, String> {
        let response = host.request_cancellable(
            port,
            "GET",
            "/v1/displays",
            &[],
            &[],
            STATE_LIMIT,
            deadline,
            Some(cancel),
        )?;
        check_status(response.status)?;
        Self::parse(&response.body)
    }

    fn parse(input: &[u8]) -> Result<Self, String> {
        let mut result: Self = parse(input)?;
        let distinct = |length, count| length == count;
        if result.displays.is_empty()
            || !distinct(
                result.displays.len(),
                result
                    .displays
                    .iter()
                    .map(|display| display.device_id.to_ascii_lowercase())
                    .collect::<HashSet<_>>()
                    .len(),
            )
            || !distinct(
                result.virtual_resolutions.len(),
                result
                    .virtual_resolutions
                    .iter()
                    .collect::<HashSet<_>>()
                    .len(),
            )
            || !distinct(
                result.virtual_refresh_rates.len(),
                result
                    .virtual_refresh_rates
                    .iter()
                    .collect::<HashSet<_>>()
                    .len(),
            )
            || result.displays.iter().any(|display| {
                display.device_id.trim().is_empty()
                    || !matches!(
                        (display.width, display.height),
                        (None, None) | (Some(100..=99999), Some(100..=99999))
                    )
                    || display.scale_percent.is_some_and(|value| !scale(value))
                    || display.scale_options.as_ref().is_some_and(|values| {
                        values.iter().any(|value| !scale(*value))
                            || !distinct(values.len(), values.iter().collect::<HashSet<_>>().len())
                    })
                    || display.modes.as_ref().is_some_and(|modes| {
                        modes.iter().any(|mode| {
                            mode.width < 100 || mode.height < 100 || !(30..=480).contains(&mode.fps)
                        })
                    })
            })
            || result.virtual_resolutions.iter().any(|size| {
                !(100..=99999).contains(&size.width) || !(100..=99999).contains(&size.height)
            })
            || result
                .virtual_refresh_rates
                .iter()
                .any(|rate| !(10..=480).contains(rate))
        {
            return Err("Host 屏幕数据格式不受支持，请更新 Host。".into());
        }
        for display in &mut result.displays {
            if display.name.trim().is_empty() {
                display.name = format!("Display {}", u64::from(display.capture_index) + 1);
            }
        }
        Ok(result)
    }

    pub fn live(&self) -> bool {
        self.supports_session_displays || self.supports_virtual_desktop_resize
    }

    pub fn cli_json(&self) -> Value {
        let displays: Vec<_> = self.displays.iter().map(Display::cli_json).collect();
        let resolutions: Vec<_> = self
            .virtual_resolutions
            .iter()
            .map(|size| {
                json!({
                    "width": size.width,
                    "height": size.height,
                    "id": format!("{}x{}", size.width, size.height),
                })
            })
            .collect();
        json!({
            "exclusiveDisplay": self.exclusive_display,
            "displays": displays,
            "virtualResolutions": resolutions,
            "virtualRefreshRates": self.virtual_refresh_rates,
            "supportsWindowGathering": self.supports_window_gathering,
            "supportsDisplayScaling": self.supports_display_scaling,
            "supportsVirtualDesktopResize": self.supports_virtual_desktop_resize,
            "supportsSessionDisplays": self.supports_session_displays,
            "supportsSessionOutputKeys": self.supports_session_output_keys,
            "supportsLiveSessionDisplays": self.live(),
        })
    }

    fn select(&self, id: Option<&str>, mode: Mode, privacy: bool) -> Result<&Display, String> {
        let supports = |display: &Display| {
            display
                .modes
                .as_ref()
                .is_some_and(|modes| modes.contains(&mode))
        };
        if privacy {
            let mut displays = self
                .displays
                .iter()
                .filter(|display| display.exclusive_virtual())
                .peekable();
            if displays.peek().is_none() {
                return Err("无法启用隐私屏。请先在对方电脑的屏幕设置中启用虚拟显示器。".into());
            }
            return displays
                .find(|display| supports(display))
                .ok_or_else(|| "虚拟屏不支持当前分辨率或帧率，请在画面设置中调整后重试。".into());
        }
        let display = match id.filter(|value| !value.is_empty()) {
            Some(id) => self
                .displays
                .iter()
                .find(|display| display.device_id.eq_ignore_ascii_case(id))
                .ok_or("所选屏幕已断开，请重新选择要分享的屏幕。")?,
            None => self
                .displays
                .iter()
                .find(|display| display.is_primary && !display.is_virtual)
                .or_else(|| self.displays.iter().find(|display| !display.is_virtual))
                .unwrap_or(&self.displays[0]),
        };
        if display.exclusive_virtual() && !supports(display) {
            return Err("该虚拟屏幕不支持当前分辨率或帧率，请从 Host 提供的选项中选择。".into());
        }
        Ok(display)
    }
}

impl Display {
    fn exclusive_virtual(&self) -> bool {
        self.is_virtual && self.supports_exclusive_capture.unwrap_or(true)
    }

    fn cli_json(&self) -> Value {
        let kind = if self.is_virtual {
            "虚拟屏幕"
        } else {
            "物理屏幕"
        };
        let modes: Vec<_> = self
            .modes
            .iter()
            .flatten()
            .map(|mode| {
                json!({
                    "width": mode.width,
                    "height": mode.height,
                    "fps": mode.fps,
                    "resolution": format!("{}x{}", mode.width, mode.height),
                })
            })
            .collect();
        json!({
            "captureIndex": self.capture_index,
            "deviceId": self.device_id,
            "name": self.name,
            "isPrimary": self.is_primary,
            "isVirtual": self.is_virtual,
            "supportsExclusiveCapture": self.supports_exclusive_capture.unwrap_or(true),
            "width": self.width,
            "height": self.height,
            "isSelected": self.is_selected,
            "scalePercent": self.scale_percent,
            "scaleOptions": self.scale_options.as_deref().unwrap_or_default(),
            "modes": modes,
            "sessionOutputKey": self.session_output_key,
            "label": format!("{} · {kind} · {}", self.name, u64::from(self.capture_index) + 1),
        })
    }
}

pub(super) struct Lease<'a> {
    pub host: &'a PairedHost,
    pub port: u16,
    pub id: String,
    pub display_id: String,
    pub exclusive: bool,
    armed: bool,
}

#[derive(Debug)]
pub(super) enum PrepareError {
    RetainedApplication,
    Other(String),
}

impl PrepareError {
    pub fn message(self) -> String {
        match self {
            Self::RetainedApplication => {
                "电脑仍保留原应用。可用原屏幕恢复，或先结束应用再更换屏幕。".into()
            }
            Self::Other(message) => message,
        }
    }
}

impl From<String> for PrepareError {
    fn from(message: String) -> Self {
        Self::Other(message)
    }
}

impl From<&str> for PrepareError {
    fn from(message: &str) -> Self {
        Self::Other(message.into())
    }
}

impl<'a> Lease<'a> {
    pub(super) fn foundation(host: &'a PairedHost, port: u16, privacy: bool) -> Self {
        Self { host, port, id: String::new(), display_id: String::new(), exclusive: privacy, armed: false }
    }

    pub fn prepare(
        host: &'a PairedHost,
        port: u16,
        inventory: &Inventory,
        selected: Option<&str>,
        mode: Mode,
        settings: &StreamSettings,
        privacy: bool,
        permit: Option<&str>,
        cancel: &AtomicBool,
    ) -> Result<Self, PrepareError> {
        let display = inventory.select(selected, mode, privacy)?;
        let gather = !display.is_virtual && settings.extras.gather_windows;
        if gather && !inventory.supports_window_gathering {
            return Err("请更新 Host，以使用集中窗口功能。".into());
        }
        let lease = Self {
            host,
            port,
            id: Uuid::new_v4().to_string(),
            display_id: display.device_id.clone(),
            exclusive: display.exclusive_virtual(),
            armed: true,
        };
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Selection<'a> {
            device_id: &'a str,
            exclusive: bool,
            request_id: &'a str,
            #[serde(flatten, skip_serializing_if = "Option::is_none")]
            virtual_mode: Option<Mode>,
            #[serde(skip_serializing_if = "Option::is_none")]
            access_permit: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            gather_windows: Option<bool>,
            #[serde(skip_serializing_if = "Option::is_none")]
            scale_percent: Option<u16>,
        }
        let body = Zeroizing::new(
            serde_json::to_vec(&Selection {
                device_id: &lease.display_id,
                exclusive: lease.exclusive,
                request_id: &lease.id,
                virtual_mode: lease.exclusive.then_some(mode),
                access_permit: permit,
                gather_windows: gather.then_some(true),
                scale_percent: (settings.extras.display_scale_percent != 0)
                    .then_some(settings.extras.display_scale_percent),
            })
            .map_err(|_| "无法编码屏幕选择。")?,
        );
        for attempt in 0..40 {
            cancelled(cancel)?;
            let response = host.request_cancellable(
                port,
                "POST",
                "/v1/displays/select",
                CONTENT,
                &body,
                ERROR_LIMIT,
                Instant::now() + Duration::from_secs(25),
                Some(cancel),
            )?;
            if response.status == 409 {
                let error: Value = parse(&response.body).unwrap_or(Value::Null);
                let reason = error["error"].as_str().unwrap_or_default();
                match reason {
                    "display_recovery_failed" => {
                        return Err("请在 Host 的显示设置中点击“修复桌面布局”，再重新连接。".into())
                    }
                    "retained_application" => return Err(PrepareError::RetainedApplication),
                    "display_mode_unavailable" => {
                        return Err("Host 屏幕不支持当前分辨率、帧率或显示模式。".into())
                    }
                    "" | "stream_active" | "display_recovering" => {}
                    _ => return Err("Host 无法准备屏幕。".into()),
                }
                if permit.is_some() && error["retrySamePermit"].as_bool() != Some(true) {
                    return Err("主机正在使用或恢复桌面。请稍后重新连接。".into());
                }
                if attempt == 39 {
                    return Err(if reason == "display_recovering" {
                        "Host 仍在恢复屏幕，请稍后重试。"
                    } else {
                        "Host 仍有串流连接，请稍后重试。"
                    }
                    .into());
                }
                let backoff = if attempt < 12 {
                    Duration::from_millis(120)
                } else {
                    Duration::from_millis(350)
                };
                wait(cancel, backoff)?;
                continue;
            }
            check_status(response.status)?;
            if parse::<Value>(&response.body)?["status"].as_str() != Some("ready") {
                return Err("Host 尚未确认屏幕准备完成。".into());
            }
            cancelled(cancel)?;
            return Ok(lease);
        }
        unreachable!("bounded display claim loop returns on its last attempt")
    }

    pub fn finish(mut self) -> Result<(), String> {
        self.abort()
    }

    fn abort(&mut self) -> Result<(), String> {
        if !std::mem::replace(&mut self.armed, false) {
            return Ok(());
        }
        let payload = json!({ "requestId": self.id, "action": "abort" });
        post(
            self,
            "/v1/displays/lease",
            &payload,
            ERROR_LIMIT,
            Instant::now() + Duration::from_secs(5),
            None,
        )
        .and_then(|response| check_status(response.status))
    }
}

impl Drop for Lease<'_> {
    fn drop(&mut self) {
        let _ = self.abort();
    }
}

pub(super) fn post(
    lease: &Lease<'_>,
    path: &str,
    payload: &impl Serialize,
    limit: usize,
    deadline: Instant,
    cancel: Option<&AtomicBool>,
) -> Result<crate::native_session::HttpResponse, String> {
    let bytes = Zeroizing::new(serde_json::to_vec(payload).map_err(|_| "无法编码 Host 请求。")?);
    lease.host.request_cancellable(
        lease.port, "POST", path, CONTENT, &bytes, limit, deadline, cancel,
    )
}

pub(super) fn parse<T: DeserializeOwned>(body: &[u8]) -> Result<T, String> {
    serde_json::from_slice(body).map_err(|_| "Host 返回了格式无效的响应。".into())
}

pub(super) fn check_status(status: u16) -> Result<(), String> {
    match status {
        200..=299 => Ok(()),
        401 | 403 => Err("Host 拒绝了设备身份。请确认选中了正确的电脑，并检查配对记录。".into()),
        404 => Err("Host 未提供此功能。请检查 Host 与客户端版本。".into()),
        409 => Err("电脑正在处理另一个会话。请结束该会话后重试。".into()),
        503 => Err("Host 串流服务暂不可用。请在电脑上检查引擎状态后重试。".into()),
        status => Err(format!("Host 请求失败（HTTP {status}）。")),
    }
}

fn scale(value: u16) -> bool {
    matches!(
        value,
        100 | 125 | 150 | 175 | 200 | 225 | 250 | 300 | 350 | 400 | 450 | 500
    )
}

#[cfg(test)]
mod cli_tests {
    use super::*;

    #[test]
    fn inventory_projection_keeps_legacy_computed_display_fields() {
        let inventory = Inventory::parse(
            br#"{
                "exclusiveDisplay": true,
                "supportsDisplayScaling": true,
                "supportsVirtualDesktopResize": true,
                "displays": [{
                    "captureIndex": 1, "deviceId": "fixture", "name": null,
                    "isPrimary": false, "isVirtual": true, "isSelected": true,
                    "modes": [{"width":1920,"height":1080,"fps":60}]
                }],
                "virtualResolutions": [{"width":1920,"height":1080}],
                "virtualRefreshRates": [60]
            }"#,
        )
        .unwrap()
        .cli_json();
        assert_eq!(inventory["exclusiveDisplay"], true);
        assert_eq!(inventory["supportsLiveSessionDisplays"], true);
        assert_eq!(inventory["supportsDisplayScaling"], true);
        assert_eq!(inventory["virtualResolutions"][0]["id"], "1920x1080");
        let display = &inventory["displays"][0];
        assert_eq!(display["label"], "Display 2 · 虚拟屏幕 · 2");
        assert_eq!(display["isSelected"], true);
        assert_eq!(display["scaleOptions"], json!([]));
        assert_eq!(display["modes"][0]["resolution"], "1920x1080");
    }
}
