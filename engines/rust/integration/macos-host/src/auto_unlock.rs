use std::{
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

const MAX_CREDENTIAL_CHARS: usize = 128;
const COOLDOWN: Duration = Duration::from_secs(10);
const KVK_RETURN: u16 = 0x24;
const KVK_DELETE: u16 = 0x33;
const KVK_SHIFT: u16 = 0x38;
const KVK_ANSI_A: u16 = 0x00;
const CG_COMMAND_FLAG: u64 = 0x100000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outcome {
    Started,
    AlreadyUnlocked,
    Cooldown,
    Unavailable,
}

impl Outcome {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Started => "started",
            Self::AlreadyUnlocked => "already_unlocked",
            Self::Cooldown => "cooldown",
            Self::Unavailable => "unavailable",
        }
    }
}

#[derive(Default)]
struct GuardState {
    in_progress: bool,
    last_attempt: Option<Instant>,
}

impl GuardState {
    fn try_begin(&mut self, now: Instant) -> bool {
        if self.in_progress
            || self
                .last_attempt
                .is_some_and(|prev| now.saturating_duration_since(prev) < COOLDOWN)
        {
            return false;
        }
        self.in_progress = true;
        self.last_attempt = Some(now);
        true
    }

    fn finish(&mut self) {
        self.in_progress = false;
    }
}

static GUARD: Mutex<GuardState> = Mutex::new(GuardState {
    in_progress: false,
    last_attempt: None,
});

struct ActiveGuard;

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = GUARD.lock() {
            guard.finish();
        }
    }
}

pub(crate) fn valid_credential(credential: &str) -> bool {
    !credential.is_empty()
        && credential.encode_utf16().count() <= MAX_CREDENTIAL_CHARS
        && !credential.contains('\0')
}

pub(crate) fn can_auto_unlock() -> bool {
    crate::session::display_power::screen_locked()
}

pub(crate) fn trigger(credential: Zeroizing<String>) -> Outcome {
    if !valid_credential(&credential) {
        return Outcome::Unavailable;
    }
    if !can_auto_unlock() {
        return Outcome::AlreadyUnlocked;
    }
    if !crate::input::Input::has_access() {
        return Outcome::Unavailable;
    }
    {
        let mut guard = GUARD.lock().unwrap_or_else(|e| e.into_inner());
        if !guard.try_begin(Instant::now()) {
            return Outcome::Cooldown;
        }
    }
    if thread::Builder::new()
        .name("piulink-auto-unlock".into())
        .spawn(move || {
            let _guard = ActiveGuard;
            run_sequence(credential);
        })
        .is_err()
    {
        if let Ok(mut guard) = GUARD.lock() {
            guard.finish();
        }
        return Outcome::Unavailable;
    }
    Outcome::Started
}

fn run_sequence(credential: Zeroizing<String>) {
    for attempt in 0..2 {
        if !can_auto_unlock() {
            return;
        }
        let _ = crate::session::display_power::wake_display();
        thread::sleep(Duration::from_millis(if attempt == 0 { 350 } else { 400 }));
        if !can_auto_unlock() {
            return;
        }
        // Shift wakes the lock screen UI without typing a character or re-sleeping like Escape.
        if let Err(err) = crate::input::Input::send_auto_unlock_key(KVK_SHIFT, 0) {
            eprintln!("Auto-unlock wake key could not be delivered: {err}");
            return;
        }
        thread::sleep(Duration::from_millis(350));
        if !can_auto_unlock() {
            return;
        }
        let _ = crate::input::Input::send_auto_unlock_key(KVK_ANSI_A, CG_COMMAND_FLAG);
        thread::sleep(Duration::from_millis(40));
        for _ in 0..2 {
            let _ = crate::input::Input::send_auto_unlock_key(KVK_DELETE, 0);
        }
        thread::sleep(Duration::from_millis(80));
        if !can_auto_unlock() {
            return;
        }
        if let Err(err) = crate::input::Input::send_auto_unlock_text(&credential) {
            eprintln!("Auto-unlock credential input rejected: {err}");
            return;
        }
        thread::sleep(Duration::from_millis(120));
        if !can_auto_unlock() {
            return;
        }
        let _ = crate::input::Input::send_auto_unlock_key(KVK_RETURN, 0);
        for _ in 0..12 {
            thread::sleep(Duration::from_millis(200));
            if !can_auto_unlock() {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_unlock_credentials_without_leaking() {
        assert!(!valid_credential(""));
        assert!(!valid_credential("abc\0def"));
        assert!(valid_credential("042001"));
        let max_len = "a".repeat(MAX_CREDENTIAL_CHARS);
        assert!(valid_credential(&max_len));
        let over_len = "a".repeat(MAX_CREDENTIAL_CHARS + 1);
        assert!(!valid_credential(&over_len));
        assert!(valid_credential(&"💬".repeat(64)));
        assert!(!valid_credential(&"💬".repeat(65)));
    }

    #[test]
    fn guard_enforces_in_progress_and_cooldown() {
        let mut guard = GuardState::default();
        let t0 = Instant::now();
        assert!(guard.try_begin(t0));
        assert!(!guard.try_begin(t0 + Duration::from_secs(1)));
        guard.finish();
        assert!(!guard.try_begin(t0 + Duration::from_secs(5)));
        assert!(guard.try_begin(t0 + COOLDOWN + Duration::from_millis(1)));
    }
}
