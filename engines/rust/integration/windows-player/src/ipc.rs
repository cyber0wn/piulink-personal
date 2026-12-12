use crate::{stream_bar, windows_bridge_policy};
use piulink_windows_player::{BitrateTelemetry, Input};
use serde::Deserialize;
use std::{
    collections::VecDeque,
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::windows::io::AsRawHandle,
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::ERROR_NO_DATA,
    System::Pipes::{
        GetNamedPipeServerProcessId, PeekNamedPipe, SetNamedPipeHandleState, PIPE_NOWAIT,
    },
};

const LIMIT: usize = 65_536;

#[derive(Clone, Copy, Default, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum MicrophoneState {
    #[default]
    Off,
    Starting,
    On,
    Stopping,
    Failed,
}

#[derive(Clone, Default)]
pub struct MicrophoneStatus {
    pub state: MicrophoneState,
    pub detail: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MicrophoneMessage {
    protocol_version: u8,
    command: String,
    microphone_state: MicrophoneState,
    #[serde(default)]
    microphone_detail: String,
}

pub struct Bridge {
    file: File,
    pending: Vec<u8>,
    outgoing: VecDeque<u8>,
}

impl Bridge {
    pub fn open(name: &str) -> io::Result<Self> {
        let server_pid = name
            .strip_prefix("piulink-engine-")
            .and_then(|value| value.split_once('-'))
            .and_then(|(pid, _)| pid.parse::<u32>().ok())
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "Invalid control pipe origin")
            })?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(format!(r"\\.\pipe\{name}"))?;
        let mut observed_pid = 0;
        if unsafe { GetNamedPipeServerProcessId(file.as_raw_handle(), &mut observed_pid) } == 0
            || observed_pid != server_pid
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Unexpected control pipe owner",
            ));
        }
        if unsafe {
            SetNamedPipeHandleState(file.as_raw_handle(), &PIPE_NOWAIT, null_mut(), null_mut())
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            file,
            pending: Vec::new(),
            outgoing: VecDeque::new(),
        })
    }

    pub fn waiting_for_presentation(&mut self, minimized: bool) -> io::Result<()> {
        self.send(serde_json::json!({
            "protocolVersion": 1, "phase": "waitingForPresentation",
            "firstFrame": false, "minimized": minimized,
        }))
    }

    pub fn report(
        &mut self,
        fps: f64,
        first: bool,
        display: bool,
        rate: BitrateTelemetry,
    ) -> io::Result<()> {
        let request = if display {
            stream_bar::pl_client_stream_display_take()
        } else {
            0
        };
        self.telemetry(fps, first, display, request, Some(rate))
    }

    pub fn request_microphone(&mut self, enabled: bool, port: u16) -> io::Result<()> {
        self.send(serde_json::json!({ "protocolVersion": 1, "microphoneRequested": enabled, "microphonePort": port }))
    }

    pub fn poll(
        &mut self,
        fps: f64,
        live: bool,
        ceiling: i32,
        mut microphone: impl FnMut(MicrophoneStatus),
        mut on_display_fps: impl FnMut(u16),
    ) -> io::Result<Option<Input>> {
        self.flush()?;
        if live {
            let request = stream_bar::pl_client_stream_display_take();
            if request != 0 {
                self.telemetry(fps, false, live, request, None)?;
            }
        }
        let mut available = 0;
        if unsafe {
            PeekNamedPipe(
                self.file.as_raw_handle(),
                null_mut(),
                0,
                null_mut(),
                &mut available,
                null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        if available != 0 {
            let mut input = [0; 4096];
            let count = self
                .file
                .read(&mut input[..(available as usize).min(4096)])?;
            if count > LIMIT - self.pending.len() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Oversized player command",
                ));
            }
            self.pending.extend_from_slice(&input[..count]);
        }
        while let Some(end) = self.pending.iter().position(|&c| c == b'\n') {
            let message: Vec<_> = self.pending.drain(..=end).collect();
            if let Ok(status) = serde_json::from_slice::<MicrophoneMessage>(&message) {
                if status.protocol_version == 1 && status.command == "microphoneStatus" {
                    microphone(MicrophoneStatus {
                        state: status.microphone_state,
                        detail: status
                            .microphone_detail
                            .chars()
                            .filter(|c| !c.is_control())
                            .take(100)
                            .collect(),
                    });
                }
                continue;
            }
            if unsafe {
                stream_bar::pl_client_stream_display_menu_update(message.as_ptr(), message.len())
            } {
                continue;
            }
            let mut value = 0;
            let kind = unsafe {
                windows_bridge_policy::pl_client_bridge_command(
                    message.as_ptr(),
                    message.len(),
                    ceiling,
                    &mut value,
                )
            };
            let control = match kind {
                1 if value >= 500 => Some(Input::Extension {
                    operation: 1,
                    value: value as u32,
                }),
                2 => Some(Input::Extension {
                    operation: 3,
                    value: u32::from(value != 0),
                }),
                3 => {
                    stream_bar::pl_client_stream_display_finish(value != 0);
                    if (15..=240).contains(&value) {
                        on_display_fps(value as u16);
                    }
                    None
                }
                _ => None,
            };
            if control.is_some() {
                return Ok(control);
            }
        }
        Ok(None)
    }

    fn telemetry(
        &mut self,
        fps: f64,
        first: bool,
        live: bool,
        request: i32,
        rate: Option<BitrateTelemetry>,
    ) -> io::Result<()> {
        let sample = rate.and_then(|stats| stats.sample);
        self.send(serde_json::json!({
            "protocolVersion": 1, "phase": "playing", "firstFrame": first, "fps": fps,
            "displayMenuSupported": live, "displayModeRequest": request,
            "autoBitrateActive": rate.map(|stats| stats.auto_active),
            "targetKbps": rate.and_then(|stats| stats.requested_kbps.or(stats.confirmed_kbps)),
            "bitrateAck": rate.and_then(|stats| stats.confirmed_kbps),
            "receivedMbps": sample.map(|sample| f64::from(sample.received_kbps) / 1000.0),
            "videoNetworkDroppedPercent": sample.and_then(|sample| sample.network_loss_percent),
            "videoFecRecoveredSourcePercent": sample.and_then(|sample| sample.fec_recovered_source_percent),
            "rttMs": sample.and_then(|sample| sample.rtt_ms),
            "renderedFps": sample.and_then(|sample| sample.rendered_fps),
            "renderMs": sample.and_then(|sample| sample.render_ms),
        }))
    }

    fn send(&mut self, message: serde_json::Value) -> io::Result<()> {
        let record = serde_json::to_vec(&message)?;
        if record.len() + 1 > LIMIT - self.outgoing.len() {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Player control reader is not responding",
            ));
        }
        self.outgoing.extend(record);
        self.outgoing.push_back(b'\n');
        self.flush()
    }

    fn flush(&mut self) -> io::Result<()> {
        while !self.outgoing.is_empty() {
            let (bytes, _) = self.outgoing.as_slices();
            match self.file.write(bytes) {
                Ok(0) => break,
                Ok(written) => {
                    self.outgoing.drain(..written);
                }
                Err(error) if error.raw_os_error() == Some(ERROR_NO_DATA as i32) => break,
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
}
