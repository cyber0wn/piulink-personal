use crate::{
    app_lifecycle::ApplicationSession,
    display::{self, HdrLease, ModeLease, ModeRetry, TopologyLease},
    display_release::{DisplayRelease, RETRY_INTERVAL},
    engine_config::{display_preparation::Preparation, display_remap::ModeChange},
    shared_capture::CaptureFeeds,
    teardown_watchdog::SessionStop,
};
use anyhow::{ensure, Result};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Condvar, Mutex, Weak,
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Default)]
pub struct DisplayModes(Arc<Reversion>);

#[derive(Default)]
struct Reversion {
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Default)]
struct State {
    closed: bool,
    worker_running: bool,
    pending: Option<Pending>,
    retry: Option<(Instant, ModeRetry)>,
    apply: Option<PendingApply>,
}

#[derive(PartialEq, Eq)]
struct Target {
    output: Option<String>,
    adapter: Option<String>,
    change: Option<ModeChange>,
    hdr: Option<bool>,
    preparation: Option<Preparation>,
}

struct Applied {
    target: Target,
    topology: Option<TopologyLease>,
    mode: Option<ModeLease>,
    hdr: Option<HdrLease>,
}

type AppliedLease = Mutex<Option<Applied>>;

struct PendingApply {
    target: Target,
    deadline: Instant,
    owner: ApplyOwner,
}

enum ApplyOwner {
    Viewers {
        lease: Weak<AppliedLease>,
        stops: Vec<Weak<SessionStop>>,
        capture: Option<Weak<CaptureFeeds>>,
    },
    Application {
        application: Weak<ApplicationSession>,
        release_delay: Duration,
    },
}

impl PendingApply {
    fn belongs_to(&self, lease: &Arc<AppliedLease>) -> bool {
        matches!(&self.owner, ApplyOwner::Viewers { lease: current, .. }
            if current.ptr_eq(&Arc::downgrade(lease)))
    }
}

impl ApplyOwner {
    fn permits_write(&self) -> bool {
        match self {
            Self::Viewers { lease, stops, .. } => {
                lease.strong_count() > 0 && has_live_receiver(stops)
            }
            Self::Application { application, .. } => application_accepts_apply(application),
        }
    }
}

fn has_live_receiver(stops: &[Weak<SessionStop>]) -> bool {
    stops.iter().any(|stop| {
        stop.upgrade().is_some_and(|stop| !stop.flag().load(Ordering::Acquire))
    })
}

impl State {
    fn finish_application(&mut self, application: &Weak<ApplicationSession>, now: Instant) -> bool {
        let mut changed = false;
        if let Some(pending) = &mut self.pending {
            if pending.application.as_ref().is_some_and(|owner| owner.ptr_eq(application)) {
                pending.deadline = Some(now + pending.delay);
                changed = true;
            }
        }
        if self.apply.as_ref().is_some_and(|pending| matches!(
            &pending.owner, ApplyOwner::Application { application: owner, .. } if owner.ptr_eq(application)
        )) {
            self.apply = None;
            changed = true;
        }
        changed
    }

    fn finish_apply_lease(
        &mut self,
        lease: &Arc<AppliedLease>,
        application: Option<&Weak<ApplicationSession>>,
        release: DisplayRelease,
    ) -> bool {
        let Some(pending) = self.apply.as_mut().filter(|pending| pending.belongs_to(lease))
        else {
            return false;
        };
        // Only a session that reached PLAY can leave an application-owned request.
        if !self.closed && matches!(pending.owner, ApplyOwner::Viewers { capture: Some(_), .. }) {
            if let Some(application) =
                application.filter(|app| release.wait_for_application(application_accepts_apply(app)))
            {
                pending.owner = ApplyOwner::Application {
                    application: application.clone(),
                    release_delay: release.delay,
                };
                eprintln!("Display apply retry retained for the running application");
                return true;
            }
        }
        self.apply = None;
        true
    }
}

impl Applied {
    fn still_applied(&self) -> bool {
        self.topology.as_ref().is_none_or(TopologyLease::still_applied)
            && self.mode.as_ref().is_none_or(ModeLease::still_applied)
            && self
                .target
                .hdr
                .is_none_or(|_| self.hdr.as_ref().is_some_and(HdrLease::still_applied))
    }
}

struct Pending {
    applied: Applied,
    application: Option<Weak<ApplicationSession>>,
    delay: Duration,
    deadline: Option<Instant>,
}

fn application_running(application: Option<&Weak<ApplicationSession>>) -> bool {
    application
        .and_then(Weak::upgrade)
        .is_some_and(|app| !app.done.load(Ordering::Acquire))
}

fn application_accepts_apply(application: &Weak<ApplicationSession>) -> bool {
    application.upgrade().is_some_and(|app| {
        !app.stop.load(Ordering::Acquire) && !app.done.load(Ordering::Acquire)
    })
}

impl Pending {
    fn remaining(&mut self, now: Instant) -> Duration {
        if let Some(deadline) = self.deadline {
            return deadline.saturating_duration_since(now);
        }
        if application_running(self.application.as_ref()) {
            return Duration::from_millis(50);
        }
        eprintln!(
            "Display mode restoration scheduled in {} ms",
            self.delay.as_millis()
        );
        self.deadline = Some(now + self.delay);
        self.delay
    }
}

pub struct StreamDisplayMode {
    reversion: Arc<Reversion>,
    applied: Arc<AppliedLease>,
    application: Option<Weak<ApplicationSession>>,
    release: DisplayRelease,
    first_frame: AtomicBool,
}

impl StreamDisplayMode {
    pub(crate) fn add_viewer(&self, stop: &Arc<SessionStop>) {
        let mut state = self.reversion.state.lock().unwrap();
        if let Some(PendingApply { owner: ApplyOwner::Viewers { stops, .. }, .. }) =
            state.apply.as_mut().filter(|pending| pending.belongs_to(&self.applied))
        {
            stops.push(Arc::downgrade(stop));
        }
    }

    pub(crate) fn bind_capture(&self, feeds: &Arc<CaptureFeeds>) {
        let mut state = self.reversion.state.lock().unwrap();
        if let Some(PendingApply { owner: ApplyOwner::Viewers { capture, .. }, .. }) =
            state.apply.as_mut().filter(|pending| pending.belongs_to(&self.applied))
        {
            *capture = Some(Arc::downgrade(feeds));
        }
    }

    pub(crate) fn first_frame_sent(&self) {
        self.first_frame.store(true, Ordering::Release);
    }
}

impl DisplayModes {
    pub(crate) fn on_application_exit(
        &self,
        session: &Arc<ApplicationSession>,
        launched_name: &str,
    ) -> impl FnOnce() + Send + 'static {
        // The original retains the launched entry even if apps.json is edited before exit.
        let revert = crate::display_release::reverts_at_app_exit(session.id, launched_name);
        let owner = Arc::downgrade(session);
        let coordinator = Arc::downgrade(&self.0);
        move || {
            if revert {
                if let Some(coordinator) = coordinator.upgrade() {
                    let mut state = coordinator.state.lock().unwrap();
                    if state.finish_application(&owner, Instant::now()) {
                        coordinator.changed.notify_one();
                    }
                }
            }
        }
    }

    pub fn recover_on_start(&self) {
        let mut state = self.0.state.lock().unwrap();
        self.0.restore(&mut state, None);
    }

    pub fn begin(
        &self,
        output: Option<String>,
        adapter: Option<String>,
        change: Option<ModeChange>,
        hdr: Option<bool>,
        preparation: Option<Preparation>,
        release: DisplayRelease,
        application: Option<&Arc<ApplicationSession>>,
        stop: &Arc<SessionStop>,
    ) -> Result<Option<StreamDisplayMode>> {
        let mut state = self.0.state.lock().unwrap();
        ensure!(!state.closed, "display mode coordinator is closed");
        state.apply = None;
        let application = application.map(Arc::downgrade);
        let mut pending = state.pending.take();
        self.0.changed.notify_one();
        if change.is_none() && hdr.is_none() && preparation.is_none() {
            if let Some(pending) = pending {
                self.0.restore(&mut state, Some(pending.applied));
            }
            return Ok(None);
        }
        let target = Target {
            output,
            adapter,
            change,
            hdr,
            preparation,
        };
        let matching = |pending: &mut Pending| {
            let same_app = match (pending.application.as_ref(), application.as_ref()) {
                (None, None) => true,
                (Some(previous), Some(current)) => previous.ptr_eq(current),
                _ => false,
            };
            same_app
                && pending.applied.target == target
                && !pending.remaining(Instant::now()).is_zero()
                && pending.applied.still_applied()
        };
        let reused = pending.as_mut().is_some_and(matching);
        let applied = if reused {
            Arc::new(Mutex::new(Some(pending.unwrap().applied)))
        } else {
            // Complete the previous restoration before taking a new baseline.
            if let Some(pending) = pending {
                self.0.restore(&mut state, Some(pending.applied));
            }
            ensure!(state.retry.is_none(), "a previous display restoration is pending");
            if let Err(error) = display::validate_current_database() {
                eprintln!(
                    "Display apply retry scheduled in {} ms: {error:#}",
                    RETRY_INTERVAL.as_millis()
                );
                let lease = Arc::new(Mutex::new(None));
                state.apply = Some(PendingApply {
                    target,
                    deadline: Instant::now() + RETRY_INTERVAL,
                    owner: ApplyOwner::Viewers {
                        lease: Arc::downgrade(&lease),
                        stops: vec![Arc::downgrade(stop)],
                        capture: None,
                    },
                });
                self.0.start_worker(&mut state);
                lease
            } else {
                let Some(applied) = self.0.apply(&mut state, target)? else {
                    return Ok(None);
                };
                Arc::new(Mutex::new(Some(applied)))
            }
        };
        Ok(Some(StreamDisplayMode {
            reversion: self.0.clone(),
            applied,
            application,
            release,
            first_frame: AtomicBool::new(reused),
        }))
    }

    pub fn close(&self) {
        let mut state = self.0.state.lock().unwrap();
        state.closed = true;
        if let Some(pending) = state.pending.take() {
            restore_once(pending.applied);
        }
        state.retry = None;
        state.apply = None;
        self.0.changed.notify_one();
    }
}

impl Drop for DisplayModes {
    fn drop(&mut self) {
        self.close();
    }
}

impl Drop for StreamDisplayMode {
    fn drop(&mut self) {
        let mut state = self.reversion.state.lock().unwrap();
        if state.finish_apply_lease(&self.applied, self.application.as_ref(), self.release) {
            self.reversion.changed.notify_one();
        }
        let Some(applied) = self.applied.lock().unwrap().take() else {
            return;
        };
        let hold = self
            .release
            .wait_for_application(application_running(self.application.as_ref()));
        if state.closed {
            restore_once(applied);
            return;
        }
        let unplayed_display = (applied.hdr.is_some() || applied.topology.is_some())
            && !self.first_frame.load(Ordering::Acquire);
        if unplayed_display || (!hold && self.release.delay.is_zero()) {
            self.reversion.restore(&mut state, Some(applied));
            return;
        }
        if hold {
            eprintln!("Display mode retained for the running application");
        } else {
            eprintln!(
                "Display mode restoration scheduled in {} ms",
                self.release.delay.as_millis(),
            );
        }
        state.pending = Some(Pending {
            applied,
            application: self.application.take(),
            delay: self.release.delay,
            deadline: (!hold).then(|| Instant::now() + self.release.delay),
        });
        self.reversion.start_worker(&mut state);
    }
}

fn restore_applied(applied: Option<Applied>) -> Result<(Option<ModeLease>, Option<TopologyLease>)> {
    let (hdr, mode, topology) = applied.map_or((None, None, None), |applied| {
        (applied.hdr, applied.mode, applied.topology)
    });
    match hdr {
        Some(hdr) => hdr.restore()?,
        None => HdrLease::recover_pending()?,
    }
    Ok((mode, topology))
}

pub(crate) fn recover_pending() -> Result<()> {
    restore_applied(None)?;
    ModeLease::recover_pending()?;
    TopologyLease::recover_pending()
}

fn restore_once(applied: Applied) {
    if let Err(error) = restore_applied(Some(applied)).and_then(|(mode, topology)| {
        mode.map_or_else(ModeLease::recover_pending, ModeLease::restore)?;
        topology.map_or_else(TopologyLease::recover_pending, TopologyLease::restore)
    }) {
        eprintln!("Display restoration failed: {error:#}");
    }
}

impl Reversion {
    fn apply(self: &Arc<Self>, state: &mut State, target: Target) -> Result<Option<Applied>> {
        let topology = match target.preparation {
            Some(choice) => TopologyLease::apply(choice, target.output.as_deref()),
            None => Ok(None),
        };
        let topology = match topology {
            Ok(topology) => topology,
            Err(error) => {
                self.restore(state, None);
                return Err(error);
            }
        };
        let mut applied = Applied { target, topology, mode: None, hdr: None };
        let target = &applied.target;
        let primary = target.preparation == Some(Preparation::Primary);
        let mode = if target.change.is_some() || primary {
            ModeLease::apply(
                target.output.as_deref(), target.adapter.as_deref(), target.change, primary,
            )
        } else {
            Ok(None)
        };
        applied.mode = match mode {
            Ok(mode) => mode,
            Err(error) => {
                self.restore(state, Some(applied));
                return Err(error);
            }
        };
        let hdr = match applied.target.hdr {
            Some(desired) => display::hdr_targets(applied.target.output.as_deref())
                .and_then(|targets| HdrLease::apply(targets, desired)),
            None => Ok(None),
        };
        match hdr {
            Ok(hdr) => applied.hdr = hdr,
            Err(error) => {
                self.restore(state, Some(applied));
                return Err(error);
            }
        }
        Ok((applied.topology.is_some() || applied.mode.is_some() || applied.hdr.is_some()).then_some(applied))
    }

    fn retry_apply(self: &Arc<Self>, state: &mut State, mut pending: PendingApply) {
        if !pending.owner.permits_write() {
            return;
        }
        if let Err(error) = display::validate_current_database() {
            eprintln!("Display apply still unavailable: {error:#}");
            pending.deadline = Instant::now() + RETRY_INTERVAL;
            state.apply = Some(pending);
            return;
        }
        let PendingApply { target, owner, .. } = pending;
        let apply = || {
            if !owner.permits_write() {
                return (Ok(None), false);
            }
            let result = self.apply(state, target);
            // A failed transaction may briefly have changed Windows before rollback.
            let changed = !matches!(&result, Ok(None));
            (result, changed)
        };
        let result = match &owner {
            ApplyOwner::Viewers { capture: Some(capture), .. } => {
                let Some(feeds) = capture.upgrade() else { return };
                feeds.reconfigure(apply)
            }
            _ => apply().0,
        };
        match result {
            Ok(Some(applied)) => match owner {
                ApplyOwner::Viewers { lease, capture, .. } => {
                    if let Some(lease) = lease.upgrade() {
                        *lease.lock().unwrap() = Some(applied);
                        if capture.is_some() {
                            eprintln!("Display apply retry completed during capture");
                        } else {
                            eprintln!("Display apply retry completed before capture binding");
                        }
                    } else {
                        self.restore(state, Some(applied));
                    }
                }
                ApplyOwner::Application { application, release_delay } => {
                    state.pending = Some(Pending {
                        applied,
                        application: Some(application),
                        delay: release_delay,
                        deadline: None,
                    });
                    eprintln!("Display apply retry completed for the retained application");
                }
            },
            Ok(None) => {}
            Err(error) => eprintln!("Display apply retry failed: {error:#}"),
        }
    }

    fn start_worker(self: &Arc<Self>, state: &mut State) {
        if !state.worker_running {
            let reversion = self.clone();
            match thread::Builder::new()
                .name("piulink-display-reversion".into())
                .spawn(move || reversion.run())
            {
                Ok(_) => state.worker_running = true,
                Err(error) => {
                    eprintln!("Display timer was unavailable: {error}");
                    if let Some(pending) = state.pending.take() {
                        restore_once(pending.applied);
                    }
                    state.retry = None;
                    state.apply = None;
                }
            }
        }
        self.changed.notify_one();
    }

    fn attempt(mut retry: ModeRetry, applied: Option<Applied>) -> Option<(Instant, ModeRetry)> {
        match restore_applied(applied).and_then(|(mode, topology)| {
            if !retry.attempt(mode)? {
                return Ok(false);
            }
            topology.map_or_else(TopologyLease::recover_pending, TopologyLease::restore)?;
            Ok(true)
        }) {
            Ok(true) => return None,
            Ok(false) => {}
            Err(error) => eprintln!("Display restoration pending: {error:#}"),
        }
        Some((Instant::now() + RETRY_INTERVAL, retry))
    }

    fn restore(self: &Arc<Self>, state: &mut State, applied: Option<Applied>) {
        state.retry = Self::attempt(ModeRetry::default(), applied);
        if state.retry.is_some() {
            self.start_worker(state);
        }
    }

    fn run(self: Arc<Self>) {
        let mut state = self.state.lock().unwrap();
        loop {
            let now = Instant::now();
            let remaining = if let Some(pending) = state.pending.as_mut() {
                pending.remaining(now)
            } else if let Some((deadline, _)) = state.retry.as_ref() {
                deadline.saturating_duration_since(now)
            } else if let Some(pending) = state.apply.as_ref() {
                pending.deadline.saturating_duration_since(now)
            } else {
                break;
            };
            if remaining.is_zero() {
                if let Some(pending) = state.pending.take() {
                    self.restore(&mut state, Some(pending.applied));
                } else if let Some((_, retry)) = state.retry.take() {
                    state.retry = Self::attempt(retry, None);
                } else if let Some(pending) = state.apply.take() {
                    self.retry_apply(&mut state, pending);
                }
            } else {
                state = self.changed.wait_timeout(state, remaining).unwrap().0;
            }
        }
        state.worker_running = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn application_exit_only_reschedules_the_departing_owners_pending_desktop() {
        let stop = Arc::new(SessionStop::default());
        let application = ApplicationSession::new(7, b"owner", &stop);
        let other = ApplicationSession::new(7, b"owner", &stop);
        let owner = Arc::downgrade(&application);
        let other = Arc::downgrade(&other);
        let target = || Target { output: None, adapter: None, change: None, hdr: None, preparation: None };
        let now = Instant::now();
        let delay = Duration::from_millis(3200);
        let mut state = State {
            pending: Some(Pending {
                applied: Applied { target: target(), topology: None, mode: None, hdr: None },
                application: Some(owner.clone()), delay, deadline: None,
            }),
            apply: Some(PendingApply {
                target: target(), deadline: now,
                owner: ApplyOwner::Application { application: owner.clone(), release_delay: delay },
            }),
            ..Default::default()
        };
        assert!(!state.finish_application(&other, now));
        assert_eq!(state.pending.as_ref().unwrap().deadline, None);
        assert!(state.apply.is_some());
        assert!(state.finish_application(&owner, now));
        assert_eq!(state.pending.as_ref().unwrap().deadline, Some(now + delay));
        assert!(state.apply.is_none());
        // A running disconnect timer is scheduled again from actual application exit.
        let later = now + Duration::from_millis(150);
        assert!(state.finish_application(&owner, later));
        assert_eq!(state.pending.as_ref().unwrap().deadline, Some(later + delay));
        state.pending.take();
        assert!(!state.finish_application(&owner, later));
    }

    #[test]
    fn an_expired_viewer_cannot_cancel_the_replacement_display_retry() {
        let old = Arc::new(Mutex::new(None));
        let current = Arc::new(Mutex::new(None));
        let stop = Arc::new(SessionStop::new(None));
        let mut state = State {
            apply: Some(PendingApply {
                target: Target { output: None, adapter: None, change: None, hdr: Some(true), preparation: None },
                deadline: Instant::now(),
                owner: ApplyOwner::Viewers {
                    lease: Arc::downgrade(&current),
                    stops: vec![Arc::downgrade(&stop)],
                    capture: None,
                },
            }),
            ..State::default()
        };
        assert!(!state.finish_apply_lease(&old, None, DisplayRelease::default()));
        assert!(state.apply.is_some());
        assert!(state.finish_apply_lease(&current, None, DisplayRelease::default()));
        assert!(state.apply.is_none());
    }

    #[test]
    fn late_apply_transfers_only_from_play_to_a_retained_application() {
        let lease = Arc::new(Mutex::new(None));
        let stop = Arc::new(SessionStop::new(None));
        let capture = Arc::new(CaptureFeeds::default());
        let application = ApplicationSession::new(1, &[0], &stop);
        let app = Arc::downgrade(&application);
        let deadline = Instant::now() + RETRY_INTERVAL;
        let new_state = |capture| State {
            apply: Some(PendingApply {
                target: Target { output: None, adapter: None, change: None, hdr: Some(true), preparation: None },
                deadline,
                owner: ApplyOwner::Viewers {
                    lease: Arc::downgrade(&lease),
                    stops: vec![Arc::downgrade(&stop)],
                    capture,
                },
            }),
            ..State::default()
        };
        let mut retained = new_state(Some(Arc::downgrade(&capture)));
        let mut disconnected = new_state(Some(Arc::downgrade(&capture)));
        let mut unplayed = new_state(None);
        let default_release = DisplayRelease::default();
        stop.request();
        assert!(retained.finish_apply_lease(&lease, Some(&app), default_release));
        let replacement = retained.apply.unwrap();
        assert!(matches!(&replacement.owner, ApplyOwner::Application { .. }));
        assert_eq!(replacement.deadline, deadline);
        assert!(replacement.owner.permits_write());
        application.stop.store(true, Ordering::Release);
        assert!(!replacement.owner.permits_write());
        application.stop.store(false, Ordering::Release);
        assert!(disconnected.finish_apply_lease(&lease, Some(&app), DisplayRelease::read(None, Some("true"))));
        assert!(disconnected.apply.is_none());
        assert!(unplayed.finish_apply_lease(&lease, Some(&app), default_release));
        assert!(unplayed.apply.is_none());
    }

    #[test]
    fn a_second_viewer_keeps_the_desktop_request_alive() {
        let first = Arc::new(SessionStop::new(None));
        let second = Arc::new(SessionStop::new(None));
        let stops = [Arc::downgrade(&first), Arc::downgrade(&second)];
        first.request();
        assert!(has_live_receiver(&stops));
        second.request();
        assert!(!has_live_receiver(&stops));
    }
}
