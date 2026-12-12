use std::time::Duration;

#[derive(Debug, PartialEq, Eq)]
pub enum ApplicationState {
    Running,
    Detached,
    Exited,
}

pub fn observe(
    detached: bool,
    wait_all: bool,
    group_running: bool,
    exit: Option<u32>,
    auto_detach: bool,
    elapsed: Duration,
) -> ApplicationState {
    if detached {
        ApplicationState::Detached
    } else if (wait_all && group_running) || exit.is_none() {
        ApplicationState::Running
    } else if auto_detach && exit == Some(0) && elapsed < Duration::from_secs(5) {
        ApplicationState::Detached
    } else {
        ApplicationState::Exited
    }
}
