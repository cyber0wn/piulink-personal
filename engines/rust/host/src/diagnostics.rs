use std::{
    collections::VecDeque,
    fmt::Write,
    io,
    sync::{
        Arc, Condvar, Mutex,
        mpsc::{self, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};

const MAX_EVENTS: usize = 256;
const MAGIC: &[u8; 8] = b"PLDIAG01";
const ENTRY_BYTES: usize = 17;
pub const MAX_HISTORY_BYTES: usize = MAGIC.len() + MAX_EVENTS * ENTRY_BYTES;
type Entry = (u128, Event);

// Event IDs are stable in the on-disk format. Only fixed messages are exported.
#[derive(Clone, Copy)]
#[repr(u8)]
pub enum Event {
    AudioRecoveryFailed = 1,
    UpnpUnavailable = 2,
    DiscoveryUnavailable = 3,
    ListenersReady = 4,
    VideoEncoderReady = 5,
    VideoEncoderUnavailable = 6,
    SessionNegotiating = 7,
    SessionNegotiated = 8,
    FirstVideoFrameSent = 9,
    SessionEnded = 10,
    NegotiationEnded = 11,
    SessionFailed = 12,
}

impl Event {
    fn from_id(id: u8) -> Option<Self> {
        Some(match id {
            1 => Self::AudioRecoveryFailed,
            2 => Self::UpnpUnavailable,
            3 => Self::DiscoveryUnavailable,
            4 => Self::ListenersReady,
            5 => Self::VideoEncoderReady,
            6 => Self::VideoEncoderUnavailable,
            7 => Self::SessionNegotiating,
            8 => Self::SessionNegotiated,
            9 => Self::FirstVideoFrameSent,
            10 => Self::SessionEnded,
            11 => Self::NegotiationEnded,
            12 => Self::SessionFailed,
            _ => return None,
        })
    }

    fn message(self) -> (&'static str, &'static str) {
        match self {
            Self::AudioRecoveryFailed => ("WARN", "Audio output recovery failed"),
            Self::UpnpUnavailable => ("WARN", "UPnP worker unavailable"),
            Self::DiscoveryUnavailable => ("WARN", "Windows discovery unavailable"),
            Self::ListenersReady => ("INFO", "Host listeners ready"),
            Self::VideoEncoderReady => ("INFO", "Video encoder available"),
            Self::VideoEncoderUnavailable => ("WARN", "Video encoder unavailable"),
            Self::SessionNegotiating => ("INFO", "RTSP negotiation started"),
            Self::SessionNegotiated => ("INFO", "RTSP negotiation accepted"),
            Self::FirstVideoFrameSent => ("INFO", "First video frame sent"),
            Self::SessionEnded => ("INFO", "Media session ended"),
            Self::NegotiationEnded => ("INFO", "Session ended before media negotiation"),
            Self::SessionFailed => ("WARN", "Session failed"),
        }
    }
}

pub fn decode_history(bytes: &[u8]) -> Option<VecDeque<Entry>> {
    let records = bytes.strip_prefix(MAGIC)?;
    if bytes.len() > MAX_HISTORY_BYTES || records.len() % ENTRY_BYTES != 0 {
        return None;
    }
    records
        .chunks_exact(ENTRY_BYTES)
        .map(|record| {
            let elapsed_ms = u128::from_le_bytes(record[..16].try_into().ok()?);
            Some((elapsed_ms, Event::from_id(record[16])?))
        })
        .collect()
}

pub fn encode_history(entries: &VecDeque<Entry>) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(MAGIC.len() + entries.len() * ENTRY_BYTES);
    bytes.extend_from_slice(MAGIC);
    for &(elapsed_ms, event) in entries {
        bytes.extend_from_slice(&elapsed_ms.to_le_bytes());
        bytes.push(event as u8);
    }
    bytes
}

#[derive(Default)]
struct State {
    entries: VecDeque<Entry>,
    revision: u64,
    saved_revision: u64,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    saved: Condvar,
}

pub struct Diagnostics {
    started: Instant,
    shared: Arc<Shared>,
    wake: Option<SyncSender<()>>,
}

impl Default for Diagnostics {
    fn default() -> Self {
        Self::with_entries(VecDeque::new())
    }
}

impl Diagnostics {
    fn with_entries(entries: VecDeque<Entry>) -> Self {
        Self {
            started: Instant::now(),
            shared: Arc::new(Shared {
                state: Mutex::new(State {
                    entries,
                    ..State::default()
                }),
                saved: Condvar::new(),
            }),
            wake: None,
        }
    }

    pub fn persistent(
        entries: VecDeque<Entry>,
        mut store: impl FnMut(&VecDeque<Entry>) -> io::Result<()> + Send + 'static,
    ) -> Self {
        let mut diagnostics = Self::with_entries(entries);
        let shared = diagnostics.shared.clone();
        let (wake, requests) = mpsc::sync_channel(1);
        // Keep the newest snapshot pending while the writer is busy.
        if thread::Builder::new()
            .name("diagnostics-history".into())
            .spawn(move || {
                while requests.recv().is_ok() {
                    let (entries, revision) = {
                        let state = shared.state.lock().unwrap();
                        if state.revision == state.saved_revision {
                            continue;
                        }
                        (state.entries.clone(), state.revision)
                    };
                    if store(&entries).is_ok() {
                        shared.state.lock().unwrap().saved_revision = revision;
                        shared.saved.notify_all();
                    }
                }
            })
            .is_ok()
        {
            diagnostics.wake = Some(wake);
        }
        diagnostics
    }

    pub fn record(&self, event: Event) {
        self.record_at(event, || self.started.elapsed().as_millis());
    }

    fn record_at(&self, event: Event, elapsed_ms: impl FnOnce() -> u128) {
        {
            let mut state = self.shared.state.lock().unwrap();
            if state.entries.len() == MAX_EVENTS {
                state.entries.pop_front();
            }
            state.entries.push_back((elapsed_ms(), event));
            state.revision += 1;
        }
        self.schedule_save();
    }

    fn schedule_save(&self) {
        if let Some(wake) = &self.wake {
            let _ = wake.try_send(());
        }
    }

    pub fn flush(&self, timeout: Duration) {
        if self.wake.is_none() {
            return;
        }
        let state = self.shared.state.lock().unwrap();
        let target = state.revision;
        self.schedule_save();
        let _guard = self
            .shared
            .saved
            .wait_timeout_while(state, timeout, |state| state.saved_revision < target)
            .unwrap();
    }

    pub fn snapshot(&self) -> String {
        let state = self.shared.state.lock().unwrap();
        let mut text = String::with_capacity(state.entries.len() * 64);
        for (elapsed_ms, event) in &state.entries {
            let (level, message) = event.message();
            writeln!(text, "[+{elapsed_ms} ms] {level} {message}").expect("writing to String");
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_can_fail_while_snapshots_stay_available_and_later_writes_recover() {
        let (attempts, written) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        let mut first = true;
        let log = Arc::new(Diagnostics::persistent(VecDeque::new(), move |entries| {
            attempts.send(entries.len()).unwrap();
            if first {
                first = false;
                wait.recv().unwrap();
                return Err(io::Error::other("simulated disk failure"));
            }
            Ok(())
        }));
        let timeout = Duration::from_secs(2);
        log.record_at(Event::ListenersReady, || 1);
        assert_eq!(written.recv_timeout(timeout).unwrap(), 1);

        let checking = log.clone();
        let (result, snapshot) = mpsc::channel();
        thread::spawn(move || result.send(checking.snapshot()).ok());
        let result = snapshot.recv_timeout(timeout);
        release.send(()).unwrap();
        assert_eq!(result.unwrap(), "[+1 ms] INFO Host listeners ready\n");

        log.record_at(Event::SessionEnded, || 2);
        log.flush(timeout);
        assert_eq!(written.recv_timeout(timeout).unwrap(), 2);
        let state = log.shared.state.lock().unwrap();
        assert_eq!(state.saved_revision, state.revision);
    }
}
