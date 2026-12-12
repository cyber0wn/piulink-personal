use serde::{Deserialize, Serialize};

/// Preferences shared with the stored Windows StreamProfile JSON format.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct StreamExtras {
    pub gather_windows: bool,
    pub content_adaptive: bool,
    pub show_performance_overlay: bool,
    pub frame_pacing: bool,
    pub multi_controller: bool,
    pub mute_on_focus_loss: bool,
    pub auto_microphone_on_demand: bool,
    pub background_gamepad: bool,
    pub host_gamepad: String,
    pub microphone_backend: String,
    pub swap_gamepad_face_buttons: bool,
    #[serde(rename = "enableYuv444")]
    pub enable_yuv444: bool,
    pub capture_system_keys: String,
    pub show_virtual_gamepad: bool,
    pub color_range: String,
    pub gamepad_deadzone_percent: u8,
    pub display_scale_percent: u16,
    pub hold_quality_on_loss: bool,
}

impl Default for StreamExtras {
    fn default() -> Self {
        Self {
            gather_windows: false,
            content_adaptive: false,
            show_performance_overlay: true,
            frame_pacing: false,
            multi_controller: true,
            mute_on_focus_loss: false,
            auto_microphone_on_demand: false,
            background_gamepad: false,
            host_gamepad: String::new(),
            microphone_backend: String::new(),
            swap_gamepad_face_buttons: false,
            enable_yuv444: false,
            capture_system_keys: "fullscreen".into(),
            show_virtual_gamepad: false,
            color_range: "auto".into(),
            gamepad_deadzone_percent: 7,
            display_scale_percent: 0,
            hold_quality_on_loss: false,
        }
    }
}

impl StreamExtras {
    pub const KEY_MODES: [&str; 3] = ["never", "fullscreen", "always"];
    pub const COLOR_RANGES: [&str; 3] = ["auto", "limited", "full"];
    pub const SCALES: [u16; 13] = [
        0, 100, 125, 150, 175, 200, 225, 250, 300, 350, 400, 450, 500,
    ];

    pub fn validate(&self) -> Result<(), String> {
        if !Self::KEY_MODES.contains(&self.capture_system_keys.as_str())
            || !Self::COLOR_RANGES.contains(&self.color_range.as_str())
            || !matches!(self.microphone_backend.as_str(), "" | "wasapi" | "usbip")
            || !matches!(self.host_gamepad.as_str(), "" | "auto" | "x360" | "ds4" | "ds5")
            || self.gamepad_deadzone_percent > 20
            || !Self::SCALES.contains(&self.display_scale_percent)
        {
            return Err("请检查高级连接设置中的快捷键、色彩范围、摇杆死区和显示缩放。".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_writes_classic_preference_names() {
        let extras = serde_json::from_str::<StreamExtras>(
            r#"{"enableYuv444":true,"displayScalePercent":150,"captureSystemKeys":"always","holdQualityOnLoss":true}"#,
        ).unwrap();
        assert!(extras.enable_yuv444);
        assert!(extras.show_performance_overlay);
        assert!(!extras.auto_microphone_on_demand);
        assert!(extras.hold_quality_on_loss);
        assert_eq!(extras.display_scale_percent, 150);
        assert_eq!(extras.capture_system_keys, "always");
        let output = serde_json::to_value(&extras).unwrap();
        assert_eq!(output["enableYuv444"], true);
        assert!(extras.validate().is_ok());
        assert!(StreamExtras {
            display_scale_percent: 109,
            ..extras
        }
        .validate()
        .is_err());
    }
}
