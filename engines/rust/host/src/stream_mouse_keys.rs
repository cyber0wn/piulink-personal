//! Per-stream Mouse Keys lease. The journal is scoped to the current logon
//! authentication ID and Windows session so service recovery cannot cross users.
use anyhow::{ensure, Context, Result};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use std::{fs, io::Write, path::PathBuf};

#[cfg(windows)]
use windows_sys::Win32::{
    Security::{GetTokenInformation, TokenSessionId, TokenStatistics, TOKEN_STATISTICS},
    System::Threading::{GetCurrentProcess, OpenProcessToken},
    UI::{Accessibility::MOUSEKEYS, WindowsAndMessaging::*},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Keys {
    flags: u32,
    max_speed: u32,
    time_to_max: u32,
    ctrl_speed: u32,
    reserved1: u32,
    reserved2: u32,
}

#[derive(Serialize, Deserialize)]
struct Journal {
    original: Keys,
    applied: Keys,
}
fn should_restore(current: Keys, applied: Keys) -> bool {
    // These flags describe system availability or the current pointer mode.
    // The accessibility preferences and speeds must still match the journal.
    let transient = MKF_AVAILABLE
        | MKF_MOUSEMODE
        | MKF_LEFTBUTTONDOWN
        | MKF_RIGHTBUTTONDOWN
        | MKF_LEFTBUTTONSEL
        | MKF_RIGHTBUTTONSEL;
    Keys {
        flags: current.flags & !transient,
        ..current
    } == Keys {
        flags: applied.flags & !transient,
        ..applied
    }
}

#[cfg(windows)]
fn to_keys(k: &MOUSEKEYS) -> Keys {
    Keys {
        flags: k.dwFlags,
        max_speed: k.iMaxSpeed,
        time_to_max: k.iTimeToMaxSpeed,
        ctrl_speed: k.iCtrlSpeed,
        reserved1: k.dwReserved1,
        reserved2: k.dwReserved2,
    }
}
#[cfg(windows)]
fn from_keys(k: Keys) -> MOUSEKEYS {
    MOUSEKEYS {
        cbSize: std::mem::size_of::<MOUSEKEYS>() as u32,
        dwFlags: k.flags,
        iMaxSpeed: k.max_speed,
        iTimeToMaxSpeed: k.time_to_max,
        iCtrlSpeed: k.ctrl_speed,
        dwReserved1: k.reserved1,
        dwReserved2: k.reserved2,
    }
}
#[cfg(windows)]
fn read() -> Result<Keys> {
    let mut k = MOUSEKEYS {
        cbSize: std::mem::size_of::<MOUSEKEYS>() as u32,
        ..Default::default()
    };
    anyhow::ensure!(
        unsafe {
            SystemParametersInfoW(
                SPI_GETMOUSEKEYS,
                k.cbSize,
                (&mut k as *mut MOUSEKEYS).cast(),
                0,
            )
        } != 0,
        "unable to read Mouse Keys settings"
    );
    Ok(to_keys(&k))
}
#[cfg(windows)]
fn set(k: Keys) -> Result<()> {
    let mut k = from_keys(k);
    anyhow::ensure!(
        unsafe {
            SystemParametersInfoW(
                SPI_SETMOUSEKEYS,
                k.cbSize,
                (&mut k as *mut MOUSEKEYS).cast(),
                0,
            )
        } != 0,
        "unable to set Mouse Keys settings"
    );
    Ok(())
}

#[cfg(windows)]
fn identity() -> Result<(String, u32)> {
    use windows_sys::Win32::Foundation::HANDLE;
    let mut token: HANDLE = std::ptr::null_mut();
    anyhow::ensure!(
        unsafe { OpenProcessToken(GetCurrentProcess(), 0x0008, &mut token) } != 0,
        "open process token failed"
    );
    struct Token(HANDLE);
    impl Drop for Token {
        fn drop(&mut self) {
            unsafe {
                windows_sys::Win32::Foundation::CloseHandle(self.0);
            }
        }
    }
    let token = Token(token);
    let mut stats: TOKEN_STATISTICS = unsafe { std::mem::zeroed() };
    anyhow::ensure!(
        unsafe {
            GetTokenInformation(
                token.0,
                TokenStatistics,
                (&mut stats as *mut TOKEN_STATISTICS).cast(),
                std::mem::size_of_val(&stats) as u32,
                &mut 0,
            )
        } != 0,
        "read token statistics failed"
    );
    let luid = stats.AuthenticationId;
    let auth = ((luid.HighPart as u32 as u64) << 32) | luid.LowPart as u64;
    let mut session = 0u32;
    anyhow::ensure!(
        unsafe {
            GetTokenInformation(
                token.0,
                TokenSessionId,
                (&mut session as *mut u32).cast(),
                std::mem::size_of::<u32>() as u32,
                &mut 0,
            )
        } != 0,
        "read token session ID failed"
    );
    Ok((format!("{auth:016x}"), session))
}

fn paths() -> Result<(PathBuf, PathBuf)> {
    let root = PathBuf::from(std::env::var_os("LOCALAPPDATA").context("missing LocalAppData")?)
        .join("PiuLink")
        .join("RustMouseKeysRecovery");
    #[cfg(windows)]
    let (auth, session) = identity()?;
    #[cfg(not(windows))]
    let (auth, session) = ("test".to_owned(), 0);
    let stem = format!("{auth}-{session}");
    Ok((
        root.join(format!("{stem}.json")),
        root.join(format!("{stem}.lock")),
    ))
}

pub struct Lease {
    _lock: fs::File,
    journal: PathBuf,
    owned: bool,
}
impl Lease {
    fn lock(journal: PathBuf, lockpath: PathBuf) -> Result<Self> {
        fs::create_dir_all(journal.parent().unwrap())?;
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lockpath)?;
        lock.try_lock_exclusive()
            .context("Mouse Keys lease is already owned")?;
        Ok(Self {
            _lock: lock,
            journal,
            owned: false,
        })
    }
    pub(crate) fn acquire() -> Result<Option<Self>> {
        #[cfg(windows)]
        {
            if unsafe { GetSystemMetrics(SM_MOUSEPRESENT) } != 0 {
                return Ok(None);
            }
            let (journal, lockpath) = paths()?;
            let mut lease = Self::lock(journal, lockpath)?;
            lease.restore()?;
            let original = read()?;
            if original.flags & MKF_MOUSEKEYSON != 0 {
                return Ok(None);
            }
            // Start from the user's complete configuration and change only the required fields.
            let mut applied = original;
            applied.flags |= MKF_MOUSEKEYSON | MKF_AVAILABLE;
            applied.max_speed = 10;
            applied.time_to_max = 1000;
            lease.record(Journal { original, applied })?;
            set(applied)?;
            ensure!(
                should_restore(read()?, applied),
                "Mouse Keys configuration was not applied as requested"
            );
            Ok(Some(lease))
        }
        #[cfg(not(windows))]
        {
            Ok(None)
        }
    }
    fn record(&mut self, j: Journal) -> Result<()> {
        let mut tmp = tempfile::NamedTempFile::new_in(self.journal.parent().unwrap())?;
        serde_json::to_writer(&mut tmp, &j)?;
        tmp.flush()?;
        tmp.as_file().sync_all()?;
        tmp.persist_noclobber(&self.journal)?;
        self.owned = true;
        Ok(())
    }
    fn restore(&mut self) -> Result<()> {
        if !self.journal.exists() {
            return Ok(());
        }
        let j: Journal = serde_json::from_slice(&fs::read(&self.journal)?)?;
        #[cfg(windows)]
        {
            if should_restore(read()?, j.applied) {
                set(j.original)?;
            }
            // Preserve user changes made while streaming; only remove our journal after safe disposition.
        }
        fs::remove_file(&self.journal)?;
        self.owned = false;
        Ok(())
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        if self.owned {
            if let Err(e) = self.restore() {
                eprintln!("Mouse Keys restoration pending: {e}");
            }
        }
    }
}
pub(crate) fn recover() -> Result<()> {
    let (journal, lockpath) = paths()?;
    if !journal.try_exists()? {
        return Ok(());
    }
    Lease::lock(journal, lockpath)?.restore()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restore_only_on_exact_applied_state() {
        let original = Keys {
            flags: 0,
            max_speed: 1,
            time_to_max: 2,
            ctrl_speed: 3,
            reserved1: 4,
            reserved2: 5,
        };
        let applied = Keys {
            flags: 1 | 2,
            max_speed: 10,
            time_to_max: 1000,
            ctrl_speed: 3,
            reserved1: 4,
            reserved2: 5,
        };
        assert!(should_restore(applied, applied));
        let mut changed = applied;
        changed.max_speed = 11;
        assert!(!should_restore(changed, applied));
        assert!(!should_restore(original, applied));
        assert!(should_restore(
            Keys {
                flags: applied.flags | MKF_MOUSEMODE,
                ..applied
            },
            applied
        ));
    }
}
