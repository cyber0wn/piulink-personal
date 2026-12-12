use std::sync::{Mutex, MutexGuard};

struct Visibility {
    manual_visible: bool,
    sessions: usize,
    next_id: u64,
    hidden_by: Option<u64>,
}

static VISIBILITY: Mutex<Visibility> = Mutex::new(Visibility {
    manual_visible: true,
    sessions: 0,
    next_id: 0,
    hidden_by: None,
});

fn state() -> MutexGuard<'static, Visibility> {
    VISIBILITY.lock().unwrap_or_else(|error| error.into_inner())
}

impl Visibility {
    fn visible(&self) -> bool {
        self.manual_visible && self.hidden_by.is_none()
    }

    fn begin(&mut self) -> u64 {
        self.sessions += 1;
        // Concurrent streams may share the same capture. Restore its cursor
        // when a second stream starts and notify the previous owner.
        if self.sessions > 1 {
            self.hidden_by = None;
        }
        self.next_id += 1;
        self.next_id
    }

    fn release(&mut self, id: u64) {
        if self.hidden_by == Some(id) {
            self.hidden_by = None;
        }
    }

    fn request(&mut self, id: u64, hidden: bool) -> u32 {
        if !hidden {
            self.release(id);
            return 2;
        }
        if self.sessions != 1 {
            return 0;
        }
        self.hidden_by = Some(id);
        1
    }

    fn finish(&mut self, id: u64) {
        self.release(id);
        self.sessions -= 1;
    }
}

pub(super) fn visible() -> bool {
    state().visible()
}

pub(super) fn toggle_manually() -> bool {
    let mut state = state();
    state.manual_visible = !state.visible();
    state.hidden_by = None;
    state.manual_visible
}

pub(super) struct Session {
    id: u64,
    hidden_operation: Option<u32>,
}

impl Session {
    pub(super) fn begin() -> Self {
        Self {
            id: state().begin(),
            hidden_operation: None,
        }
    }

    pub(super) fn request(&mut self, operation: u32, hidden: bool) -> u32 {
        let ack = state().request(self.id, hidden);
        self.hidden_operation = (ack == 1).then_some(operation);
        ack
    }

    pub(super) fn take_revoked(&mut self) -> Option<u32> {
        if self.hidden_operation.is_some() && state().hidden_by != Some(self.id) {
            self.hidden_operation.take()
        } else {
            None
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        state().finish(self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::Visibility;

    #[test]
    fn single_client_can_hide_and_restore_but_shared_capture_stays_visible() {
        let mut state = Visibility {
            manual_visible: true,
            sessions: 0,
            next_id: 0,
            hidden_by: None,
        };
        let first = state.begin();
        assert_eq!(state.request(first, true), 1);
        assert!(!state.visible());

        let second = state.begin();
        assert!(state.visible());
        assert_eq!(state.hidden_by, None);
        assert_eq!(state.request(first, true), 0);
        state.finish(second);
        assert!(state.visible());

        assert_eq!(state.request(first, true), 1);
        assert_eq!(state.request(first, false), 2);
        assert!(state.visible());
        assert_eq!(state.request(first, true), 1);
        state.finish(first);
        assert!(state.visible());
    }
}
