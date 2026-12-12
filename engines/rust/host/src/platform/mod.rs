use anyhow::Result;
use std::process::Child;

#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(any(target_os = "linux", test))]
pub(crate) mod linux_keysym;
#[cfg(target_os = "linux")]
pub(crate) mod linux_unlock;

#[derive(Clone, Debug)]
pub struct DisplayInfo {
    pub id: String,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub refresh_hz: u32,
}

#[derive(Clone, Copy, Debug)]
pub enum VideoCodec {
    H264,
    Hevc,
}

#[derive(Clone, Debug)]
pub struct VideoCaptureRequest {
    pub display_id: Option<String>,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub codec: VideoCodec,
}

pub trait InputSink: Send {
    fn mouse_move_rel(&mut self, dx: i16, dy: i16);
    fn mouse_move_abs(&mut self, x: i16, y: i16, ref_w: i16, ref_h: i16);
    fn mouse_button(&mut self, down: bool, button: u8);
    fn mouse_scroll(&mut self, clicks: i16);
    fn key_event(&mut self, vk_code: u16, down: bool);
}

pub trait HostPlatformBackend: Send + Sync {
    fn os_name(&self) -> &'static str;
    fn enumerate_displays(&self) -> Vec<DisplayInfo>;
    fn spawn_ffmpeg_annexb(&self, req: &VideoCaptureRequest) -> Result<Child>;
    fn open_input_sink(&self, video: [u32; 2]) -> Box<dyn InputSink>;
    fn is_screen_locked(&self) -> bool {
        false
    }
    fn trigger_auto_unlock(&self, _credential: zeroize::Zeroizing<String>) -> &'static str {
        "unavailable"
    }
    fn wake_mac(&self, _local_ip: std::net::IpAddr) -> Option<String> {
        None
    }
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn parse_valid_unicast_mac(text: &str) -> Option<String> {
    let trimmed = text.trim();
    let hex: String = trimmed.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    if hex.len() != 12
        || trimmed
            .chars()
            .any(|c| !c.is_ascii_hexdigit() && !matches!(c, ':' | '-'))
    {
        return None;
    }
    let mut bytes = [0u8; 6];
    for (i, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()?;
    }
    (bytes != [0; 6] && bytes[0] & 1 == 0).then(|| {
        bytes
            .iter()
            .map(|b| format!("{b:02X}"))
            .collect::<Vec<_>>()
            .join(":")
    })
}

#[cfg(test)]
mod tests {
    use super::parse_valid_unicast_mac;

    #[test]
    fn validates_and_normalizes_unicast_mac_addresses() {
        assert_eq!(
            parse_valid_unicast_mac("aa:bb:cc:dd:ee:ff\n").as_deref(),
            Some("AA:BB:CC:DD:EE:FF")
        );
        assert_eq!(parse_valid_unicast_mac("00:00:00:00:00:00"), None);
        assert_eq!(parse_valid_unicast_mac("01:00:5e:00:00:01"), None);
        assert_eq!(parse_valid_unicast_mac("invalid"), None);
    }
}

#[cfg(target_os = "linux")]
pub fn active_backend() -> Box<dyn HostPlatformBackend> {
    Box::new(linux::LinuxHostBackend::default())
}

#[cfg(not(target_os = "linux"))]
pub fn active_backend() -> Box<dyn HostPlatformBackend> {
    struct FallbackBackend;
    struct NoopInput;
    impl InputSink for NoopInput {
        fn mouse_move_rel(&mut self, _: i16, _: i16) {}
        fn mouse_move_abs(&mut self, _: i16, _: i16, _: i16, _: i16) {}
        fn mouse_button(&mut self, _: bool, _: u8) {}
        fn mouse_scroll(&mut self, _: i16) {}
        fn key_event(&mut self, _: u16, _: bool) {}
    }
    impl HostPlatformBackend for FallbackBackend {
        fn os_name(&self) -> &'static str {
            std::env::consts::OS
        }
        fn enumerate_displays(&self) -> Vec<DisplayInfo> {
            vec![DisplayInfo {
                id: "default".into(),
                name: "Primary Display".into(),
                width: 1920,
                height: 1080,
                refresh_hz: 60,
            }]
        }
        fn spawn_ffmpeg_annexb(&self, _req: &VideoCaptureRequest) -> Result<Child> {
            anyhow::bail!("Unsupported host capture OS")
        }
        fn open_input_sink(&self, _: [u32; 2]) -> Box<dyn InputSink> {
            Box::new(NoopInput)
        }
    }
    Box::new(FallbackBackend)
}
