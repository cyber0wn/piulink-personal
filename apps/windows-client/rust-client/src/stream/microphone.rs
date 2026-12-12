mod capture;
pub(super) mod demand;
mod wire;
pub(super) mod foundation;

use super::display::Lease;
use std::{
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

const SAMPLE_RATE: u32 = 16_000;
const FRAME_BYTES: usize = (SAMPLE_RATE / 50) as usize * size_of::<i16>();
const PACKET_POLL: Duration = Duration::from_millis(5);

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Failure {
    InactiveSession,
    UpdateHost,
    HostBusy,
    VirtualInput,
    SecureConnection,
    LocalCapture,
    UnsupportedBackend,
    Disconnected,
}

impl Failure {
    pub fn message(&self) -> &'static str {
        match self {
            Self::InactiveSession => "请重新连接主机后再开启麦克风。",
            Self::UpdateHost => "请更新 PiuLink 被控端后再使用麦克风。",
            Self::HostBusy => "主机麦克风正在使用，请稍后重试。",
            Self::VirtualInput => "主机缺少可用的虚拟录音设备。",
            Self::SecureConnection => "无法验证麦克风连接，请确认主机在线并已配对。",
            Self::LocalCapture => {
                "无法使用本机麦克风，请检查 Windows 权限、默认录音设备和静音设置。"
            }
            Self::UnsupportedBackend => "主机未确认所选麦克风接收方式。请检查主机驱动或改为由主机选择。",
            Self::Disconnected => "麦克风连接已断开，请重试。",
        }
    }
}

pub(super) fn run(
    lease: &Lease<'_>,
    cancel: &AtomicBool,
    demand: Option<&AtomicBool>,
    foundation: Option<(&foundation::Session, u16)>,
    requested_backend: &str,
    ready: impl FnOnce(String),
) -> Result<(), Failure> {
    let stopped = || {
        cancel.load(Ordering::Acquire)
            || demand.is_some_and(|active| !active.load(Ordering::Acquire))
    };
    let result = share(lease, cancel, foundation, requested_backend, stopped, ready);
    if stopped() {
        return Ok(());
    }
    result
}

fn share(
    lease: &Lease<'_>,
    cancel: &AtomicBool,
    foundation: Option<(&foundation::Session, u16)>,
    requested_backend: &str,
    stopped: impl Fn() -> bool,
    ready: impl FnOnce(String),
) -> Result<(), Failure> {
    if stopped() {
        return Ok(());
    }
    if !requested_backend.is_empty() {
        if foundation.is_some() || !matches!(requested_backend, "usbip" | "wasapi") {
            return Err(Failure::UnsupportedBackend);
        }
        let request = serde_json::json!({"sessionId": lease.id, "action":"virtualMicrophoneUse", "capabilitiesOnly":true});
        let reply = super::display::post(lease, "/v1/displays/input-status", &request, 1024,
            Instant::now() + Duration::from_secs(4), Some(cancel)).map_err(|_| Failure::SecureConnection)?;
        if reply.status != 200 { return Err(Failure::UnsupportedBackend); }
        let status: serde_json::Value = super::display::parse(&reply.body).map_err(|_| Failure::UnsupportedBackend)?;
        if !status["backends"].as_array().is_some_and(|list| list.iter().any(|item| item.as_str() == Some(requested_backend))) {
            return Err(Failure::UnsupportedBackend);
        }
    }
    let mut transport: Box<dyn Transport + '_> = match foundation {
        Some((session, port)) => {
            let mut peer = lease.host.peer_addr();
            peer.set_port(port);
            Box::new(foundation::Sender::open(session, peer)?)
        }
        None => Box::new(wire::Transport::open(lease.host, lease.port, &lease.id, requested_backend, cancel)?),
    };
    if stopped() {
        return Ok(());
    }
    let _com = capture::Apartment::enter()?;
    let capture = capture::Source::open()?;
    let mut notify = Some(ready);
    let mut frame = FrameBuilder::new();
    let mut last_capture = Instant::now();
    let mut last_mute_check = last_capture;

    while !stopped() {
        transport.pump()?;
        if transport.started() {
            if let Some(notify) = notify.take().filter(|_| !stopped()) {
                notify(transport.take_device_name());
            }
        }
        if last_mute_check.elapsed() >= Duration::from_millis(500) {
            capture.require_unmuted()?;
            last_mute_check = Instant::now();
        }
        if capture.read(cancel, |bytes, silence, discontinuity| {
            if discontinuity {
                frame.reset();
            }
            let mut send = |frame: &[u8]| {
                if stopped() {
                    return Ok(());
                }
                transport.send(frame)
            };
            if bytes.is_empty() {
                frame.push_silence(silence, &mut send)
            } else {
                frame.push(bytes, &mut send)
            }
        })? {
            last_capture = Instant::now();
        }
        if last_capture.elapsed() >= Duration::from_secs(2) {
            return Err(Failure::LocalCapture);
        }
        thread::sleep(PACKET_POLL);
    }
    Ok(())
}

trait Transport {
    fn pump(&mut self) -> Result<(), Failure>;
    fn started(&self) -> bool;
    fn take_device_name(&mut self) -> String;
    fn send(&mut self, frame: &[u8]) -> Result<(), Failure>;
}

impl Transport for wire::Transport {
    fn pump(&mut self) -> Result<(), Failure> { self.pump() }
    fn started(&self) -> bool { self.started() }
    fn take_device_name(&mut self) -> String { self.take_device_name() }
    fn send(&mut self, frame: &[u8]) -> Result<(), Failure> { self.send(frame) }
}

struct FrameBuilder {
    bytes: Zeroizing<[u8; FRAME_BYTES]>,
    written: usize,
}

impl FrameBuilder {
    fn new() -> Self {
        Self {
            bytes: Zeroizing::new([0; FRAME_BYTES]),
            written: 0,
        }
    }

    fn reset(&mut self) {
        self.written = 0;
    }

    fn push(
        &mut self,
        mut bytes: &[u8],
        send: &mut impl FnMut(&[u8]) -> Result<(), Failure>,
    ) -> Result<(), Failure> {
        while !bytes.is_empty() {
            let count = bytes.len().min(FRAME_BYTES - self.written);
            let end = self.written + count;
            self.bytes[self.written..end].copy_from_slice(&bytes[..count]);
            self.written = end;
            bytes = &bytes[count..];
            if self.written == FRAME_BYTES {
                send(self.bytes.as_slice())?;
                self.reset();
            }
        }
        Ok(())
    }

    fn push_silence(
        &mut self,
        mut length: usize,
        send: &mut impl FnMut(&[u8]) -> Result<(), Failure>,
    ) -> Result<(), Failure> {
        const SILENT: [u8; FRAME_BYTES] = [0; FRAME_BYTES];
        while length > 0 {
            let count = length.min(SILENT.len());
            self.push(&SILENT[..count], send)?;
            length -= count;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pcm_assembler_preserves_sample_order_and_discards_partial_discontinuity() {
        let mut frame = FrameBuilder::new();
        let mut packets = Vec::new();
        let first: Vec<_> = (-50i16..110).flat_map(i16::to_le_bytes).collect();
        let mut emit = |bytes: &[u8]| {
            packets.push(bytes.to_owned());
            Ok(())
        };
        frame.push(&[8, 9], &mut emit).unwrap();
        frame.reset();
        frame.push(&first, &mut emit).unwrap();
        frame
            .push_silence(first.len() + FRAME_BYTES, &mut emit)
            .unwrap();
        assert_eq!(packets.len(), 2);
        assert_eq!(packets[0][..first.len()], first);
        assert_eq!(packets[0][first.len()..], [0; FRAME_BYTES / 2]);
        assert_eq!(packets[1], [0; FRAME_BYTES]);
    }
}
