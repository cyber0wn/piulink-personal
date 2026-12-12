use serde::Deserialize;
use std::{
    env,
    io::Write,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::PathBuf,
    process::{Child, Command, ExitStatus, Stdio},
    ptr::null,
    sync::atomic::AtomicBool,
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM},
    System::JobObjects::*,
    UI::WindowsAndMessaging::{EnumWindows, GetWindowThreadProcessId, PostMessageW, WM_CLOSE},
};
use zeroize::Zeroizing;

use super::{
    cancelled,
    launch::NegotiatedLaunch,
    pipe::{EnginePipe, ReadStatus},
    wait, CANCELLED,
};

pub(super) struct Player(PathBuf);

pub(crate) fn edit_key_mappings() -> Result<(), String> {
    Player::find()?
        .command()
        .arg("--piulink-key-mappings")
        .spawn()
        .map(|_| ())
        .map_err(|error| format!("无法打开按键映射（{error}）。"))
}

impl Player {
    pub fn find() -> Result<Self, String> {
        let executable = env::current_exe().map_err(|_| "无法定位当前客户端。")?;
        let player = executable.with_file_name("PiuLink-Stream-Rust.exe");
        if player.is_file() {
            Ok(Self(player))
        } else {
            Err("找不到整合端播放器。请修复 PiuLink 安装。".into())
        }
    }

    fn command(&self) -> Command {
        let mut command = Command::new(&self.0);
        let theme = if crate::settings::Appearance::load().dark() {
            "dark"
        } else {
            "light"
        };
        command.env("PIULINK_PLAYER_APPEARANCE", theme);
        if let Some(parent) = self.0.parent() {
            command.current_dir(parent);
        }
        command
    }

    pub fn launch(
        &self,
        parameters: &NegotiatedLaunch<'_>,
        pipe: &EnginePipe,
        live: bool,
        auto_reconnect: bool,
    ) -> Result<Session, String> {
        let payload = Zeroizing::new(
            serde_json::to_vec(parameters).map_err(|_| "无法编码串流会话画面参数。")?,
        );
        let mut command = self.command();
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .env("PIULINK_ENGINE_PIPE", &pipe.name)
            .env(
                "PIULINK_SESSION_RECONNECT",
                if auto_reconnect { "1" } else { "0" },
            )
            .env(
                "PIULINK_SESSION_MICROPHONE",
                if parameters.lease_id.is_empty() {
                    "foundation"
                } else {
                    "1"
                },
            )
            .env(
                "PIULINK_SESSION_DISPLAY_CONTROL",
                if live { "1" } else { "0" },
            );
        let job = create_job()?;
        let mut session = Session {
            child: command.spawn().map_err(|_| "无法启动整合端播放器。")?,
            _job: job,
        };
        if unsafe {
            AssignProcessToJobObject(session._job.as_raw_handle(), session.child.as_raw_handle())
        } == 0
        {
            return Err("无法将播放器加入可清理的串流会话。".into());
        }
        let mut pipe = session
            .child
            .stdin
            .take()
            .ok_or("播放器没有打开私有会话通道。")?;
        pipe.write_all(&payload)
            .and_then(|()| pipe.write_all(b"\n"))
            .map_err(|_| "无法向播放器传递会话参数。")?;
        Ok(session)
    }
}
pub(super) struct Session {
    child: Child,
    _job: OwnedHandle,
}

pub(super) enum StartOutcome {
    Presented,
    Interrupted,
}

impl Session {
    pub fn startup(
        &mut self,
        pipe: &mut EnginePipe,
        cancel: &AtomicBool,
    ) -> Result<StartOutcome, String> {
        const TIMEOUT: Duration = Duration::from_secs(25);
        let mut deadline = Instant::now() + TIMEOUT;
        let mut connected = false;
        let mut disconnected = false;
        loop {
            cancelled(cancel)?;
            if let Some(exit) = self.poll()? {
                if exit.success() {
                    return Err(CANCELLED.into());
                }
                if exit.code() == Some(10) {
                    return Ok(StartOutcome::Interrupted);
                }
                return Err(format!("播放器在显示远端首帧前退出（状态 {exit}）。"));
            }
            if !connected {
                connected = pipe.poll_connection(self.child.id())?;
            }
            if connected && !disconnected {
                match pipe.read()? {
                    ReadStatus::Line(message) => match startup_notice(&message)? {
                        StartupEvent::Presented => return Ok(StartOutcome::Presented),
                        StartupEvent::Minimized => deadline = Instant::now() + TIMEOUT,
                        StartupEvent::Pending => {}
                    },
                    ReadStatus::Pending => {}
                    ReadStatus::Closed => disconnected = true,
                }
            }
            if Instant::now() >= deadline {
                return Err(if disconnected {
                    "播放器在显示远端首帧前关闭了控制通道。"
                } else {
                    "等待播放器显示远端首帧超时。"
                }
                .into());
            }
            wait(cancel, Duration::from_millis(10))?;
        }
    }

    pub fn poll(&mut self) -> Result<Option<ExitStatus>, String> {
        self.child
            .try_wait()
            .map_err(|_| "无法读取播放器的退出状态。".into())
    }

    pub fn stop(&mut self) -> Result<(), String> {
        let mut status = self.poll()?;
        if status.is_none() {
            unsafe {
                EnumWindows(Some(close_process_window), self.child.id() as LPARAM);
            }
            let deadline = Instant::now() + Duration::from_secs(4);
            while status.is_none() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(15));
                status = self.poll()?;
            }
        }
        if let Some(status) = status {
            return status
                .success()
                .then_some(())
                .ok_or_else(|| format!("播放器退出异常（{status}）。"));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        Err("播放器未在时间内正常退出，请手动重连。".into())
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StartupNotice {
    protocol_version: u8,
    phase: Option<String>,
    #[serde(default)]
    first_frame: bool,
    #[serde(default)]
    minimized: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum StartupEvent {
    Presented,
    Minimized,
    Pending,
}

fn startup_notice(message: &[u8]) -> Result<StartupEvent, String> {
    let notice: StartupNotice =
        serde_json::from_slice(message).map_err(|_| "播放器返回了无效的启动事件。")?;
    if notice.protocol_version != 1 {
        return Err("播放器的串流控制协议版本不受支持。".into());
    }
    match (
        notice.phase.as_deref(),
        notice.first_frame,
        notice.minimized,
    ) {
        (Some("playing"), true, false) => Ok(StartupEvent::Presented),
        (_, true, _) => Err("播放器返回了无效的首帧事件。".into()),
        (Some("waitingForPresentation"), false, true) => Ok(StartupEvent::Minimized),
        _ => Ok(StartupEvent::Pending),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_requires_an_explicit_playing_first_frame_on_protocol_v1() {
        for unrelated in [
            br#"{"protocolVersion":1,"phase":"playing","firstFrame":false}"#.as_slice(),
            br#"{"protocolVersion":1,"phase":"playing"}"#,
            br#"{"protocolVersion":1,"microphoneRequested":true}"#,
        ] {
            assert_eq!(startup_notice(unrelated).unwrap(), StartupEvent::Pending);
        }
        assert_eq!(
            startup_notice(br#"{"protocolVersion":1,"phase":"playing","firstFrame":true}"#)
                .unwrap(),
            StartupEvent::Presented
        );
        assert_eq!(
            startup_notice(br#"{"protocolVersion":1,"phase":"waitingForPresentation","firstFrame":false,"minimized":true}"#)
                .unwrap(),
            StartupEvent::Minimized
        );
        for invalid in [
            br#"{"protocolVersion":1,"phase":"waiting","firstFrame":true}"#.as_slice(),
            br#"{"protocolVersion":2,"phase":"playing","firstFrame":true}"#,
            br#"{"protocolVersion":1,"phase":"playing","firstFrame":"true"}"#,
        ] {
            assert!(startup_notice(invalid).is_err());
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

unsafe extern "system" fn close_process_window(
    window: HWND,
    pid: LPARAM,
) -> windows_sys::core::BOOL {
    let mut owner = 0u32;
    unsafe {
        GetWindowThreadProcessId(window, &mut owner);
    }
    if owner as LPARAM == pid {
        unsafe {
            PostMessageW(window, WM_CLOSE, 0, 0);
        }
    }
    1
}

fn create_job() -> Result<OwnedHandle, String> {
    let handle = unsafe { CreateJobObjectW(null(), null()) };
    if handle.is_null() {
        return Err("无法创建播放器会话。".into());
    }
    let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
    let mut information = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    information.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    if unsafe {
        SetInformationJobObject(
            handle.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&information as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            std::mem::size_of_val(&information) as u32,
        )
    } == 0
    {
        return Err("无法设置播放器退出时的进程清理。".into());
    }
    Ok(handle)
}
