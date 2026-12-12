use anyhow::{ensure, Context, Result};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt::Write;
use std::time::Duration;

pub const DEFAULT_PING_TIMEOUT: Duration = Duration::from_secs(20);

#[path = "display_remap.rs"]
pub mod display_remap;
#[path = "display_hdr_policy.rs"]
mod display_hdr_policy;
#[path = "display_preparation.rs"]
pub(crate) mod display_preparation;
use display_preparation::Preparation;
use display_hdr_policy::DisplayHdrPolicy;

fn structured(value: &str) -> bool {
    value.starts_with('[')
        || value.strip_prefix('{').is_some_and(|body| {
            let body = body.trim_start();
            body.is_empty() || body.starts_with(['"', '}'])
        })
}

// Sunshine options can span lines inside a list, including lists for other settings.
// Treat # and brackets inside a JSON string as literal command characters.
fn entries(config: &str) -> impl Iterator<Item = (&str, String)> {
    let mut lines = config.trim_start_matches('\u{feff}').lines();
    std::iter::from_fn(move || {
        while let Some(line) = lines.next() {
            let Some((key, raw)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim();
            if key.is_empty() || key.contains('#') {
                continue;
            }
            let raw = raw.trim_start();
            if !structured(raw) {
                let value = raw.split('#').next().unwrap_or("");
                if !value.trim_end().is_empty() {
                    return Some((key, value.to_owned()));
                }
                continue;
            }
            let mut data = String::new();
            let mut depth = 0usize;
            let mut quoted = false;
            let mut escaped = false;
            'list: for part in std::iter::once(raw).chain(lines.by_ref()) {
                for c in part.chars() {
                    if !quoted && c == '#' {
                        break;
                    }
                    data.push(c);
                    if quoted {
                        if escaped {
                            escaped = false;
                        } else if c == '\\' {
                            escaped = true;
                        } else if c == '"' {
                            quoted = false;
                        }
                    } else {
                        match c {
                            '"' => quoted = true,
                            '[' | '{' => depth += 1,
                            ']' | '}' => {
                                depth -= 1;
                                if depth == 0 {
                                    break 'list;
                                }
                            }
                            _ => {}
                        }
                    }
                }
                data.push('\n');
            }
            return Some((key, data));
        }
        None
    })
}

pub fn option(config: &str, name: &str) -> Option<String> {
    entries(config).find_map(|(key, value)| {
        (key == name).then(|| {
            if structured(&value) {
                value
            } else {
                value.trim_end().to_owned()
            }
        })
    })
}

pub fn options(config: &str) -> BTreeMap<&str, String> {
    let mut options = BTreeMap::new();
    for (key, value) in entries(config) {
        options.entry(key).or_insert(value);
    }
    options
}

pub fn serialize(document: &Value) -> Result<String> {
    let entries = document
        .as_object()
        .context("expected a configuration object")?;
    let mut output = String::new();
    for (key, value) in entries {
        ensure!(
            !key.is_empty()
                && key
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b)),
            "invalid configuration option name"
        );
        let value = match value {
            Value::Null => continue,
            Value::String(text) if text.is_empty() => continue,
            Value::String(text) if structured(text.trim_start()) => {
                serde_json::from_str::<Value>(text)
                    .with_context(|| format!("invalid JSON value for {key}"))?;
                text.clone()
            }
            Value::String(text) => {
                ensure!(
                    !text.contains(['\r', '\n', '\0', '#']),
                    "invalid scalar value for {key}"
                );
                text.clone()
            }
            other => other.to_string(),
        };
        writeln!(output, "{key} = {value}")?;
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn nvenc_options_preserve_unspecified_settings_and_normalize_legacy_values() {
        assert_eq!(VideoSettings::read("").encoder_options.nvenc, NvencOptions::default());
        assert_eq!(
            VideoSettings::read("nvenc_twopass=full_res\nnvenc_split_encode=enabled").encoder_options.nvenc,
            NvencOptions { preset: None, multipass: Some("full_res"), split: Some("enabled") }
        );
        assert_eq!(
            VideoSettings::read("nvenc_twopass=unknown\nnvenc_split_encode=unknown").encoder_options.nvenc,
            NvencOptions { preset: None, multipass: Some("quarter_res"), split: Some("driver_decides") }
        );
    }

    #[test]
    fn configuration_round_trips_guid_and_multiline_object() {
        let display = "{03359fa9-133a-53b3-9115-3abcc2342abd}";
        let mapping = "{\n  \"mixed\":[{\"note\":\"leave # and ] as text\"}]\n}";
        let settings =
            serialize(&json!({"output_name":display,"dd_mode_remapping":mapping})).unwrap();
        let options = options(&settings);
        assert_eq!(options["output_name"], display);
        assert_eq!(options["dd_mode_remapping"], mapping);
        assert!(serialize(&json!({"encoder":"software\nport = 80"})).is_err());
    }

    #[test]
    fn upnp_requires_an_explicit_affirmative_option() {
        for config in [
            "",
            "upnp=0",
            "upnp=disabled",
            "upnp=invalid1",
            "upnp=0\nupnp=1",
        ] {
            assert!(!upnp_enabled(config));
        }
        for value in ["1", "true", "yes", "enable", "enabled", "on"] {
            assert!(upnp_enabled(&format!("upnp = {value} # saved option")));
        }
    }
}

// Match bool_f for existing Sunshine profiles, including legacy values containing '1'.
pub fn stream_audio(config: &str) -> bool {
    enabled(config, "stream_audio")
}

/// Sunshine accepts fec_percentage values from 1 through 255 and defaults to 20.
/// Invalid or out-of-range values retain that default.
pub fn fec_percentage(config: &str) -> u32 {
    option(config, "fec_percentage")
        .and_then(|value| value.trim().parse::<u32>().ok())
        .filter(|value| (1..=255).contains(value))
        .unwrap_or(20)
}

/// Sunshine defaults to 10 seconds. The sentinel `-1` means keep that default.
pub fn ping_timeout(config: &str) -> Duration {
    let milliseconds = option(config, "ping_timeout")
        // Intentionally use strict decimal parsing. Pinned Sunshine's byte
        // accumulator interprets a one-byte typo such as `x` as 72 ms.
        .and_then(|value| value.trim().parse::<i32>().ok())
        .filter(|value| *value >= -1)
        .unwrap_or(-1);
    if milliseconds == -1 {
        DEFAULT_PING_TIMEOUT
    } else {
        Duration::from_millis(milliseconds as u64)
    }
}

pub fn upnp_enabled(config: &str) -> bool {
    option(config, "upnp").is_some_and(|value| {
        matches!(
            value.as_str(),
            "1" | "true" | "yes" | "enable" | "enabled" | "on"
        )
    })
}

pub fn enabled(config: &str, key: &str) -> bool {
    option(config, key).is_none_or(|value| {
        matches!(value.as_str(), "true" | "yes" | "enable" | "enabled" | "on")
            || value.contains('1')
    })
}

pub fn locale(config: &str) -> String {
    const LOCALES: &[&str] = &[
        "bg", "cs", "de", "en", "en_GB", "en_US", "es", "fr", "hu", "it", "ja", "ko", "pl", "pt",
        "pt_BR", "ru", "sv", "tr", "uk", "vi", "zh", "zh_TW",
    ];
    // The original restricted option tests the untrimmed value before
    // accepting a locale. In particular, "zh # comment" falls back to "en".
    entries(config)
        .find_map(|(key, value)| (key == "locale").then_some(value))
        .filter(|value| LOCALES.contains(&value.as_str()))
        .unwrap_or_else(|| "en".into())
}

#[derive(Default)]
pub struct VideoSettings {
    pub capture: Option<String>,
    pub adapter: Option<String>,
    pub encoder: Option<String>,
    pub output: Option<String>,
    pub hevc: i32,
    pub av1: i32,
    pub encoder_options: EncoderOptions,
    pub(crate) display_mode: Option<anyhow::Result<display_remap::ModeOptions>>,
    pub(crate) display_preparation: Option<Preparation>,
    pub(crate) display_hdr: DisplayHdrPolicy,
    pub display_release: crate::display_release::DisplayRelease,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EncoderOptions {
    pub nvenc: NvencOptions,
    pub nvenc_realtime_hags: bool,
    pub amf_quality: Option<&'static str>,
    pub amf_usage: Option<&'static str>,
    pub amf_rate: Option<&'static str>,
    pub amf_coder: Option<&'static str>,
    pub qsv_preset: Option<&'static str>,
    pub qsv_cavlc: Option<bool>,
    pub software_av1_preset: Option<&'static str>,
}

fn named_option(config: &str, key: &str, names: &[&'static str]) -> Option<&'static str> {
    let value = option(config, key)?;
    names.iter().copied().find(|name| *name == value)
}

fn svtav1_preset(name: Option<&str>) -> &'static str {
    match name {
        Some("veryslow") => "1",
        Some("slower") => "2",
        Some("slow") => "4",
        Some("medium") => "5",
        Some("fast") => "7",
        Some("faster") => "9",
        Some("veryfast") => "10",
        Some("ultrafast") => "12",
        _ => "11",
    }
}

impl EncoderOptions {
    fn read(config: &str, software_av1: bool) -> Self {
        let entropy = |key| match option(config, key).as_deref() {
            Some("cabac" | "ac") => Some(false),
            Some("cavlc" | "vlc") => Some(true),
            _ => None,
        };
        Self {
            nvenc: NvencOptions::read(config),
            nvenc_realtime_hags: option(config, "nvenc_realtime_hags").is_some_and(|value| {
                matches!(
                    value.to_ascii_lowercase().as_str(),
                    "1" | "true" | "yes" | "enable" | "enabled" | "on"
                )
            }),
            amf_quality: named_option(config, "amd_quality", &["balanced", "quality", "speed"]),
            amf_usage: named_option(
                config,
                "amd_usage",
                &["lowlatency", "lowlatency_high_quality", "transcoding", "ultralowlatency", "webcam"],
            ),
            amf_rate: named_option(config, "amd_rc", &["cbr", "cqp", "vbr_latency", "vbr_peak"]),
            amf_coder: option(config, "amd_coder").map(|_| match entropy("amd_coder") {
                Some(true) => "cavlc",
                Some(false) => "cabac",
                None => "auto",
            }),
            qsv_preset: named_option(
                config,
                "qsv_preset",
                &["veryslow", "slower", "slow", "medium", "fast", "faster", "veryfast"],
            ),
            qsv_cavlc: match option(config, "qsv_coder").as_deref() {
                Some("auto") => Some(false),
                _ => entropy("qsv_coder"),
            },
            software_av1_preset: software_av1
                .then(|| svtav1_preset(option(config, "sw_preset").as_deref())),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NvencOptions {
    pub preset: Option<u8>,
    pub multipass: Option<&'static str>,
    pub split: Option<&'static str>,
}

impl NvencOptions {
    fn read(config: &str) -> Self {
        Self {
            preset: option(config, "nvenc_preset")
                .and_then(|value| value.parse().ok())
                .filter(|value| (1..=7).contains(value)),
            multipass: option(config, "nvenc_twopass").as_deref().map(|value| match value {
                "disabled" => "disabled",
                "full_res" => "full_res",
                _ => "quarter_res",
            }),
            split: option(config, "nvenc_split_encode").as_deref().map(|value| match value {
                "disabled" => "disabled",
                "enabled" => "enabled",
                _ => "driver_decides",
            }),
        }
    }
}

impl VideoSettings {
    pub fn read(config: &str) -> Self {
        let mode = |key| {
            option(config, key)
                .and_then(|value| value.parse().ok())
                .filter(|value| (0..=3).contains(value))
                .unwrap_or(0)
        };
        let encoder = option(config, "encoder");
        let av1 = mode("av1_mode");
        // Keep automatic fallback off the CPU AV1 encoder. An explicit AV1
        // mode with the software backend opts into this experimental path.
        let software_av1 = encoder.as_deref() == Some("software") && av1 >= 2;
        let display_preparation = option(config, "dd_configuration_option");
        let preparation = Preparation::read(display_preparation.as_deref());
        let display_mode = preparation.map(|_| {
            display_remap::ModeOptions::read(
                option(config, "dd_resolution_option").as_deref(),
                option(config, "dd_manual_resolution").unwrap_or_default(),
                option(config, "dd_refresh_rate_option").as_deref(),
                option(config, "dd_manual_refresh_rate").unwrap_or_default(),
                option(config, "dd_mode_remapping").as_deref(),
            )
        });
        Self {
            capture: option(config, "capture"),
            adapter: option(config, "adapter_name"),
            encoder,
            output: option(config, "output_name"),
            hevc: mode("hevc_mode"),
            av1,
            encoder_options: EncoderOptions::read(config, software_av1),
            display_mode,
            display_preparation: preparation,
            display_hdr: DisplayHdrPolicy::read(
                display_preparation.as_deref(),
                option(config, "dd_hdr_option").as_deref(),
            ),
            display_release: crate::display_release::DisplayRelease::read(
                option(config, "dd_config_revert_delay").as_deref(),
                option(config, "dd_config_revert_on_disconnect").as_deref(),
            ),
        }
    }
}

#[cfg(test)]
mod display_config_tests {
    use super::*;

    #[test]
    fn configured_display_policy_reaches_the_authenticated_launch_mode() {
        let mapping = r#"dd_mode_remapping={"mixed":[{"requested_fps":"60","final_resolution":"1600x900"}]}"#;
        assert!(VideoSettings::read(mapping).display_mode.is_none());
        let enabled = format!("dd_configuration_option=ensure_active\n{mapping}");
        let settings = VideoSettings::read(&enabled);
        let rules = settings.display_mode.unwrap().unwrap();
        let sops_off = rules.resolve_launch(Some("1920x1080x60"), false).unwrap().unwrap();
        assert_eq!(sops_off.resolution, None);
        assert_eq!(sops_off.refresh_rate.unwrap().numerator, 60);
        let mapped = rules.resolve_launch(Some("1920x1080x60"), true).unwrap().unwrap();
        assert_eq!(mapped.resolution, Some([1600, 900]));
        assert!(rules.resolve_launch(Some("1920x1080"), true).is_err());
        assert!(rules.resolve_launch(Some("1920x1080x60x1"), true).is_err());
    }

    #[test]
    fn hdr_auto_is_read_independently_of_resolution_remapping() {
        let settings = VideoSettings::read(
            "dd_configuration_option = verify_only\ndd_resolution_option = disabled\ndd_refresh_rate_option = disabled",
        );
        assert!(settings.display_mode.unwrap().unwrap().resolve_launch(None, true).unwrap().is_none());
        assert_eq!(settings.display_hdr.requested(Some("1"), false), Some(true));
        assert_eq!(settings.display_hdr.requested(None, false), Some(false));
        let disabled = VideoSettings::read("dd_configuration_option=verify_only\ndd_hdr_option=disabled");
        assert_eq!(disabled.display_hdr.requested(Some("1"), false), None);
        assert_eq!(VideoSettings::read("dd_hdr_option=auto").display_hdr.requested(Some("1"), false), None);
    }

    #[test]
    fn fec_percentage_matches_sunshine_range_and_default() {
        assert_eq!(fec_percentage(""), 20);
        assert_eq!(fec_percentage("fec_percentage=1"), 1);
        assert_eq!(fec_percentage("fec_percentage=80"), 80);
        assert_eq!(fec_percentage("fec_percentage=81"), 81);
        assert_eq!(fec_percentage("fec_percentage=255"), 255);
        for value in ["0", "256", "-1", "invalid"] {
            assert_eq!(fec_percentage(&format!("fec_percentage={value}")), 20, "{value}");
        }
    }

    #[test]
    fn ping_timeout_uses_the_configured_default_sentinel_and_bounds() {
        assert_eq!(ping_timeout(""), Duration::from_secs(20));
        assert_eq!(ping_timeout("ping_timeout=-1"), Duration::from_secs(20));
        assert_eq!(ping_timeout("ping_timeout=0"), Duration::ZERO);
        assert_eq!(ping_timeout("ping_timeout=1"), Duration::from_millis(1));
        assert_eq!(
            ping_timeout("ping_timeout=2147483647"),
            Duration::from_millis(i32::MAX as u64)
        );
        for value in ["-2", "2147483648", "not-a-number", "x"] {
            assert_eq!(
                ping_timeout(&format!("ping_timeout={value}")),
                Duration::from_secs(20),
                "{value}"
            );
        }
    }
}

#[derive(Clone)]
pub struct AudioSinks {
    pub physical: Option<String>,
    pub virtual_sink: Option<String>,
    pub install_steam_drivers: bool,
}

impl Default for AudioSinks {
    fn default() -> Self {
        Self::read("")
    }
}

impl AudioSinks {
    pub fn read(config: &str) -> Self {
        Self {
            physical: option(config, "audio_sink"),
            virtual_sink: option(config, "virtual_sink"),
            install_steam_drivers: enabled(config, "install_steam_audio_drivers"),
        }
    }
}
