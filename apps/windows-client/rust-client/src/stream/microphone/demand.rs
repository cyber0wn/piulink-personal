use super::super::{display, wait};
use serde::Deserialize;
use serde_json::json;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::Sender,
    },
    time::{Duration, Instant},
};

#[derive(Default)]
pub(in crate::stream) struct Demand {
    active: bool,
    suppressed: bool,
}

impl Demand {
    pub fn update(&mut self, active: Option<bool>) {
        self.active = active == Some(true);
        if active == Some(false) {
            self.suppressed = false;
        }
    }

    pub fn wants_capture(&self) -> bool {
        self.active && !self.suppressed
    }

    pub fn suppress(&mut self) {
        self.suppressed = true;
    }
}

#[derive(Deserialize)]
struct InputStatus {
    active: bool,
}

pub(in crate::stream) fn poll(
    lease: &display::Lease<'_>,
    updates: Sender<Option<bool>>,
    confirmed: &AtomicBool,
    stop: &AtomicBool,
) {
    let request = json!({ "sessionId": lease.id, "action": "virtualMicrophoneUse" });
    loop {
        let response = display::post(
            lease,
            "/v1/displays/input-status",
            &request,
            512,
            Instant::now() + Duration::from_millis(2200),
            Some(stop),
        );
        let (active, interval) = match response {
            Ok(reply) if reply.status == 200 => match display::parse::<InputStatus>(&reply.body) {
                Ok(state) => (Some(state.active), Duration::from_millis(1200)),
                Err(_) => (None, Duration::from_secs(3)),
            },
            Ok(reply) if matches!(reply.status, 400 | 401 | 404) => {
                break;
            }
            _ => (None, Duration::from_secs(3)),
        };
        confirmed.store(active == Some(true), Ordering::Release);
        if updates.send(active).is_err() || wait(stop, interval).is_err() {
            break;
        }
    }
    confirmed.store(false, Ordering::Release);
    let _ = updates.send(None);
}

#[cfg(test)]
mod tests {
    use super::Demand;

    #[test]
    fn muting_a_host_request_keeps_it_muted_until_the_next_request() {
        let mut demand = Demand::default();
        assert!(!demand.wants_capture());
        demand.update(Some(true));
        assert!(demand.wants_capture());
        demand.suppress();
        demand.update(Some(true));
        assert!(!demand.wants_capture());
        demand.update(None);
        assert!(!demand.wants_capture());
        demand.update(Some(true));
        assert!(!demand.wants_capture());
        demand.update(Some(false));
        assert!(!demand.wants_capture());
        demand.update(Some(true));
        assert!(demand.wants_capture());
    }
}
