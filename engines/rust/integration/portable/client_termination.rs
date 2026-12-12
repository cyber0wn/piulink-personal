use std::sync::{
    atomic::{AtomicBool, Ordering},
    Mutex,
};
use std::thread::{self, JoinHandle};

type Callback = unsafe extern "C" fn(i32);

struct State {
    callback: Option<Callback>,
    reason: Option<i32>,
    streaming: bool,
    worker: Option<JoinHandle<()>>,
}

struct Termination {
    interrupted: AtomicBool,
    state: Mutex<State>,
}

impl Termination {
    const fn new() -> Self {
        Self {
            interrupted: AtomicBool::new(false),
            state: Mutex::new(State {
                callback: None,
                reason: None,
                streaming: false,
                worker: None,
            }),
        }
    }

    fn arm(&self, callback: Callback) {
        let mut state = self.state.lock().unwrap();
        debug_assert!(state.worker.is_none());
        state.callback = Some(callback);
        state.reason = None;
        state.streaming = false;
        self.interrupted.store(false, Ordering::Release);
    }

    fn signal(&self, reason: i32) -> bool {
        let mut state = self.state.lock().unwrap();
        if self.interrupted() || state.worker.is_some() {
            return true;
        }
        let Some(callback) = state.callback else {
            return true;
        };
        let reason = *state.reason.get_or_insert(reason);
        // A worker can enter LiStopConnection itself. Keep the lock until we
        // publish its handle so that a concurrent drain can see it.
        let worker = thread::Builder::new()
            .name("AsyncTerm".to_owned())
            .spawn(move || unsafe {
                callback(reason);
            });
        match worker {
            Ok(worker) => {
                state.worker = Some(worker);
                true
            }
            Err(_) => false,
        }
    }

    fn interrupted(&self) -> bool {
        self.interrupted.load(Ordering::Acquire)
    }

    fn interrupt(&self) {
        self.interrupted.store(true, Ordering::Release);
    }

    fn drain(&self) {
        let worker = {
            let mut state = self.state.lock().unwrap();
            state.callback = None;
            state.streaming = false;
            state.worker.take()
        };
        // Joining ourselves would deadlock callers which stop from the
        // termination callback. Such a callback already owns its reason.
        if let Some(worker) = worker {
            if worker.thread().id() != thread::current().id() {
                let _ = worker.join();
            }
        }
    }

    fn streaming(&self) {
        self.state.lock().unwrap().streaming = true;
    }

    fn can_quit_app(&self) -> bool {
        let state = self.state.lock().unwrap();
        state.streaming && state.reason.unwrap_or(0) == 0
    }
}

static TERMINATION: Termination = Termination::new();

#[no_mangle]
pub extern "C" fn pl_client_termination_arm(callback: Callback) {
    TERMINATION.arm(callback);
}

#[no_mangle]
pub extern "C" fn pl_client_termination_signal(reason: i32) -> bool {
    TERMINATION.signal(reason)
}

#[no_mangle]
pub extern "C" fn pl_client_termination_interrupted() -> bool {
    TERMINATION.interrupted()
}

#[no_mangle]
pub extern "C" fn pl_client_termination_interrupt() {
    TERMINATION.interrupt();
}

#[no_mangle]
pub extern "C" fn pl_client_termination_drain() {
    TERMINATION.drain();
}

#[no_mangle]
pub extern "C" fn pl_client_termination_streaming() {
    TERMINATION.streaming();
}

#[no_mangle]
pub extern "C" fn pl_client_termination_can_quit_app() -> bool {
    TERMINATION.can_quit_app()
}

// The native UI keeps its translations and maps these result categories to them.
#[no_mangle]
pub extern "C" fn pl_client_termination_classify(reason: i32) -> u8 {
    match reason {
        0 => 0,
        -100 => 1,
        -101 => 2,
        -102 | -103 => 3,
        -104 => 4,
        other if other.unsigned_abs() > 1000 => 6,
        _ => 5,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{self, Sender};
    use std::time::Duration;

    static RESULTS: Mutex<Vec<i32>> = Mutex::new(Vec::new());
    static SELF_STOP: Termination = Termination::new();
    static SELF_FINISHED: Mutex<Option<Sender<i32>>> = Mutex::new(None);

    unsafe extern "C" fn log(reason: i32) {
        RESULTS.lock().unwrap().push(reason);
    }

    unsafe extern "C" fn stop_from_callback(reason: i32) {
        SELF_STOP.interrupt();
        SELF_STOP.drain();
        SELF_FINISHED
            .lock()
            .unwrap()
            .take()
            .unwrap()
            .send(reason)
            .unwrap();
    }

    #[test]
    fn concurrent_errors_are_delivered_once_before_rearming() {
        let termination = Termination::new();
        termination.arm(log);
        thread::scope(|scope| {
            for reason in 1..=32 {
                let termination = &termination;
                scope.spawn(move || assert!(termination.signal(-reason)));
            }
        });
        termination.streaming();
        assert!(
            !termination.can_quit_app(),
            "startup must not erase an early failure"
        );
        termination.interrupt();
        termination.drain();
        let first = RESULTS.lock().unwrap().clone();
        assert_eq!(first.len(), 1);
        assert!((-32..=-1).contains(&first[0]));

        termination.arm(log);
        termination.streaming();
        termination.interrupt();
        assert!(termination.can_quit_app());
        assert!(termination.signal(-100));
        termination.drain();
        assert_eq!(*RESULTS.lock().unwrap(), first);
        assert_eq!(pl_client_termination_classify(i32::MIN), 6);
    }

    #[test]
    fn callback_can_stop_without_joining_itself() {
        let (send, receive) = mpsc::channel();
        *SELF_FINISHED.lock().unwrap() = Some(send);
        SELF_STOP.arm(stop_from_callback);
        assert!(SELF_STOP.signal(-104));
        assert_eq!(receive.recv_timeout(Duration::from_secs(3)).unwrap(), -104);
        assert!(SELF_STOP.interrupted());
    }
}
