use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    thread,
    time::{Duration, Instant},
};

const LIMIT: Duration = Duration::from_secs(10);
const BEFORE_MEDIA: u8 = 0;
const LIVE: u8 = 1;
const STOPPING: u8 = 2;
const FINISHED: u8 = 3;
const EXPIRED: u8 = 4;
const WATCHDOG_EXIT: u32 = 79;

pub(crate) struct ServiceStop {
    pub(crate) event: std::os::windows::io::OwnedHandle,
    pub(crate) system_owned: bool,
}

pub(crate) fn open_service_stop(id: uuid::Uuid) -> io::Result<ServiceStop> {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use std::ptr::null_mut;
    use windows_sys::Win32::{
        Foundation::{ERROR_SUCCESS, LocalFree},
        Security::{
            Authorization::{GetSecurityInfo, SE_KERNEL_OBJECT},
            IsWellKnownSid, OWNER_SECURITY_INFORMATION, WinLocalSystemSid,
        },
        System::Threading::{
            OpenEventW, SYNCHRONIZATION_READ_CONTROL, SYNCHRONIZATION_SYNCHRONIZE,
        },
    };
    let name: Vec<_> = format!("Global\\PiuLinkRustStop-{id}")
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let access = SYNCHRONIZATION_SYNCHRONIZE | SYNCHRONIZATION_READ_CONTROL;
    let inspectable = unsafe { OpenEventW(access, 0, name.as_ptr()) };
    let (handle, system_owned) = if inspectable.is_null() {
        // A service from an older package permits waiting, but not owner inspection.
        (
            unsafe { OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, 0, name.as_ptr()) },
            false,
        )
    } else {
        let mut owner = null_mut();
        let mut descriptor = null_mut();
        let system_owned = unsafe {
            let status = GetSecurityInfo(
                inspectable,
                SE_KERNEL_OBJECT,
                OWNER_SECURITY_INFORMATION,
                &mut owner,
                null_mut(),
                null_mut(),
                null_mut(),
                &mut descriptor,
            );
            let verified = status == ERROR_SUCCESS
                && !owner.is_null()
                && IsWellKnownSid(owner, WinLocalSystemSid) != 0;
            if !descriptor.is_null() {
                LocalFree(descriptor);
            }
            verified
        };
        (inspectable, system_owned)
    };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    Ok(ServiceStop {
        event: unsafe { OwnedHandle::from_raw_handle(handle) },
        system_owned,
    })
}

pub(crate) struct Watchdog(Sender<Change>);

impl Watchdog {
    pub(crate) fn start() -> io::Result<Self> {
        let (wake, changes) = mpsc::channel();
        thread::Builder::new()
            .name("piulink-teardown-watchdog".into())
            .spawn(move || {
                if wait_for_expiry(changes) {
                    terminate_worker();
                }
            })?;
        Ok(Self(wake))
    }

    #[cfg(test)]
    pub(crate) fn record_arms() -> (Self, impl Fn() -> bool) {
        let (send, receive) = mpsc::channel();
        (Self(send), move || {
            matches!(receive.try_recv(), Ok(Change::Arm(_)))
        })
    }
}

struct Deadline {
    expires: Instant,
    state: Arc<AtomicU8>,
}

enum Change {
    Arm(Deadline),
    Disarm,
}

fn wait_for_expiry(changes: Receiver<Change>) -> bool {
    let mut pending: Vec<Deadline> = Vec::new();
    loop {
        pending.retain(|timer| timer.state.load(Ordering::Acquire) == STOPPING);
        let next = pending
            .iter()
            .enumerate()
            .min_by_key(|(_, timer)| timer.expires);
        let message = if let Some((index, timer)) = next {
            let wait = timer.expires.saturating_duration_since(Instant::now());
            if wait.is_zero() {
                let timer = pending.swap_remove(index);
                if timer
                    .state
                    .compare_exchange(STOPPING, EXPIRED, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    return true;
                }
                continue;
            }
            match changes.recv_timeout(wait) {
                Ok(message) => message,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return false,
            }
        } else {
            match changes.recv() {
                Ok(message) => message,
                Err(_) => return false,
            }
        };
        if let Change::Arm(timer) = message {
            pending.push(timer);
        }
    }
}

fn terminate_worker() -> ! {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};

    // A stuck driver thread may hold a loader or logging lock. Terminate this
    // worker only, so the service can reap its job and run journal recovery.
    unsafe {
        TerminateProcess(GetCurrentProcess(), WATCHDOG_EXIT);
    }
    std::process::abort();
}

struct Ticket {
    state: Arc<AtomicU8>,
    changes: Sender<Change>,
}

impl Ticket {
    fn start_media(&self) {
        let _ =
            self.state
                .compare_exchange(BEFORE_MEDIA, LIVE, Ordering::SeqCst, Ordering::SeqCst);
    }

    fn begin(&self, now: Instant) {
        if self
            .state
            .compare_exchange(LIVE, STOPPING, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            let _ = self.changes.send(Change::Arm(Deadline {
                expires: now + LIMIT,
                state: self.state.clone(),
            }));
        }
    }

    fn finish(&self) {
        let mut previous = self.state.load(Ordering::Acquire);
        while previous < FINISHED {
            match self.state.compare_exchange_weak(
                previous,
                FINISHED,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(STOPPING) => {
                    let _ = self.changes.send(Change::Disarm);
                    return;
                }
                Ok(_) => return,
                Err(observed) => previous = observed,
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct SessionStop {
    requested: AtomicBool,
    ticket: Option<Ticket>,
}

impl SessionStop {
    pub(crate) fn new(watchdog: Option<&Watchdog>) -> Self {
        Self {
            requested: false.into(),
            ticket: watchdog.map(|watchdog| Ticket {
                state: Arc::new(AtomicU8::new(BEFORE_MEDIA)),
                changes: watchdog.0.clone(),
            }),
        }
    }

    pub(crate) fn flag(&self) -> &AtomicBool {
        &self.requested
    }

    pub(crate) fn request(&self) {
        self.requested.store(true, Ordering::SeqCst);
        self.begin_teardown();
    }

    pub(crate) fn start_media(&self) {
        if let Some(ticket) = &self.ticket {
            ticket.start_media();
            // Cancellation may race with admission of the RTSP PLAY.
            if self.requested.load(Ordering::SeqCst) {
                ticket.begin(Instant::now());
            }
        }
    }

    pub(crate) fn begin_teardown(&self) {
        if let Some(ticket) = &self.ticket {
            ticket.begin(Instant::now());
        }
    }

    pub(crate) fn finish(&self) {
        if let Some(ticket) = &self.ticket {
            ticket.finish();
        }
    }

    pub(crate) fn on_teardown(&self) -> BeginTeardown<'_> {
        BeginTeardown(self)
    }

    #[cfg(test)]
    pub(crate) fn armed(&self) -> bool {
        self.ticket
            .as_ref()
            .is_some_and(|ticket| ticket.state.load(Ordering::Acquire) == STOPPING)
    }
}

pub(crate) struct BeginTeardown<'a>(&'a SessionStop);

impl Drop for BeginTeardown<'_> {
    fn drop(&mut self) {
        self.0.begin_teardown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (Watchdog, Receiver<Change>) {
        let (tx, rx) = mpsc::channel();
        (Watchdog(tx), rx)
    }

    #[test]
    fn first_teardown_sets_the_deadline_and_finish_blocks_late_signal() {
        let (watchdog, events) = fixture();
        let stop = SessionStop::new(Some(&watchdog));
        stop.start_media();
        let now = Instant::now();
        let ticket = stop.ticket.as_ref().unwrap();
        ticket.begin(now);
        ticket.begin(now + Duration::from_secs(5));
        let Change::Arm(timer) = events.try_recv().unwrap() else {
            panic!("expected arm")
        };
        assert_eq!(timer.expires, now + LIMIT);
        assert!(events.try_recv().is_err());
        stop.finish();
        stop.request();
        assert!(matches!(events.try_recv(), Ok(Change::Disarm)));
        assert!(events.try_recv().is_err());
        assert_eq!(timer.state.load(Ordering::Acquire), FINISHED);
    }

    #[test]
    fn expired_timer_claims_only_its_session() {
        let (watchdog, events) = fixture();
        let stopped = SessionStop::new(Some(&watchdog));
        let viewer = SessionStop::new(Some(&watchdog));
        stopped.start_media();
        viewer.start_media();
        stopped
            .ticket
            .as_ref()
            .unwrap()
            .begin(Instant::now() - LIMIT);
        assert!(wait_for_expiry(events));
        stopped.finish();
        assert_eq!(
            stopped.ticket.unwrap().state.load(Ordering::Acquire),
            EXPIRED
        );
        assert_eq!(viewer.ticket.unwrap().state.load(Ordering::Acquire), LIVE);
        assert!(!viewer.requested.load(Ordering::Acquire));
    }

    #[test]
    fn cleanup_scope_arms_before_older_resources_drop() {
        let (watchdog, events) = fixture();
        let stop = SessionStop::new(Some(&watchdog));
        stop.start_media();
        struct Resource<'a>(&'a Receiver<Change>);
        impl Drop for Resource<'_> {
            fn drop(&mut self) {
                assert!(matches!(self.0.try_recv(), Ok(Change::Arm(_))));
            }
        }
        {
            let _resource = Resource(&events);
            let _teardown = stop.on_teardown();
        }
        stop.finish();
        assert!(matches!(events.try_recv(), Ok(Change::Disarm)));
    }

    #[test]
    fn finished_and_unsupervised_sessions_never_expire() {
        let (watchdog, events) = fixture();
        let stop = SessionStop::new(Some(&watchdog));
        stop.start_media();
        stop.ticket.as_ref().unwrap().begin(Instant::now() - LIMIT);
        stop.finish();
        drop(stop);
        drop(watchdog);
        assert!(!wait_for_expiry(events));

        let standalone = SessionStop::default();
        standalone.request();
        assert!(standalone.flag().load(Ordering::Acquire));
        assert!(standalone.ticket.is_none());
    }

    #[test]
    fn app_launch_without_media_cannot_arm_the_watchdog() {
        let (watchdog, events) = fixture();
        let stop = SessionStop::new(Some(&watchdog));
        stop.request();
        assert!(events.try_recv().is_err());
        stop.finish();
        stop.start_media();
        assert!(events.try_recv().is_err());
    }
}
