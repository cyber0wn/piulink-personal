use std::{mem, sync::Mutex};

const STATUS_WINDOW_MS: u64 = 3000;
const STATUS_UNCHANGED: i32 = -1;
const STATUS_OKAY: i32 = 0;
const STATUS_POOR: i32 = 1;
const NO_NETWORK_SAMPLE: u32 = u32::MAX;

#[derive(Default)]
struct ConnectionStatus {
    first_ms: u64,
    interval_ms: u64,
    good: u64,
    total: u64,
    previous_loss: i64,
    status: i32,
}

impl ConnectionStatus {
    fn see(&mut self, now: u64, previous: u32, frame: u32) -> i32 {
        if previous == 0 {
            self.first_ms = now;
            return STATUS_UNCHANGED;
        }
        if now.saturating_sub(self.first_ms) < STATUS_WINDOW_MS {
            return STATUS_UNCHANGED;
        }

        let mut change = STATUS_UNCHANGED;
        if now.saturating_sub(self.interval_ms) >= STATUS_WINDOW_MS {
            if self.total != 0 {
                let loss = 100 - (self.good * 100 / self.total) as i64;
                if self.status != STATUS_POOR
                    && (loss >= 30 || (loss >= 15 && self.previous_loss >= 15))
                {
                    change = STATUS_POOR;
                } else if self.status != STATUS_OKAY && loss <= 5 {
                    change = STATUS_OKAY;
                }
                if change != STATUS_UNCHANGED {
                    self.status = change;
                }
                self.previous_loss = loss;
            }
            self.interval_ms = now;
            self.good = 0;
            self.total = 0;
        }
        self.total += u64::from(frame.wrapping_sub(previous));
        change
    }
}

#[derive(Default)]
struct ReceiveWindow {
    pending: Option<(u32, bool)>,
    total: u64,
    missing: u64,
}

impl ReceiveWindow {
    fn see(&mut self, frame: u32) {
        if let Some((previous, complete)) = self.pending {
            let distance = frame.wrapping_sub(previous);
            // The RTP queue orders frame IDs in a 16-bit sequence window.
            if distance == 0 || distance > u32::from(i16::MAX as u16) {
                return;
            }
            self.total += u64::from(distance);
            self.missing += u64::from(distance) - u64::from(complete);
        }
        self.pending = Some((frame, false));
    }

    fn complete(&mut self, frame: u32) {
        if let Some((pending, complete)) = &mut self.pending {
            if *pending == frame {
                *complete = true;
            }
        }
    }

    fn take(&mut self) -> u32 {
        let total = mem::take(&mut self.total);
        let missing = mem::take(&mut self.missing);
        if total == 0 {
            return NO_NETWORK_SAMPLE;
        }
        (missing * 10_000 / total) as u32
    }
}

struct VideoLoss {
    network: ReceiveWindow,
    status: ConnectionStatus,
}

// The native receiver owns one session at a time. Its control initialization
// resets both counters before starting the RTP and bridge workers.
static LOSS: Mutex<Option<VideoLoss>> = Mutex::new(None);

#[no_mangle]
pub extern "C" fn pl_client_video_loss_reset() {
    *LOSS.lock().unwrap() = Some(VideoLoss {
        network: ReceiveWindow::default(),
        status: ConnectionStatus::default(),
    });
}

#[no_mangle]
pub extern "C" fn pl_client_video_loss_seen(now: u64, previous: u32, frame: u32) -> i32 {
    let mut loss = LOSS.lock().unwrap();
    let Some(loss) = loss.as_mut() else {
        return STATUS_UNCHANGED;
    };
    loss.network.see(frame);
    loss.status.see(now, previous, frame)
}

#[no_mangle]
pub extern "C" fn pl_client_video_loss_delivered() {
    if let Some(loss) = LOSS.lock().unwrap().as_mut() {
        loss.status.good += 1;
    }
}

#[no_mangle]
pub extern "C" fn pl_client_video_loss_complete(frame: u32) {
    if let Some(loss) = LOSS.lock().unwrap().as_mut() {
        loss.network.complete(frame);
    }
}

#[no_mangle]
pub extern "C" fn pl_client_video_loss_take() -> u32 {
    LOSS.lock()
        .unwrap()
        .as_mut()
        .map_or(NO_NETWORK_SAMPLE, |loss| loss.network.take())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirms_loss_only_when_a_newer_frame_arrives() {
        let mut window = ReceiveWindow::default();
        window.see(1);
        window.complete(1);
        assert_eq!(window.take(), NO_NETWORK_SAMPLE);
        window.see(6);
        window.see(6);
        window.complete(1);
        assert_eq!(window.take(), 8000);
        assert_eq!(window.take(), NO_NETWORK_SAMPLE);
        window.see(7);
        assert_eq!(window.take(), 10_000);
        window.complete(7);
        window.see(8);
        assert_eq!(window.take(), 0);
    }

    #[test]
    fn spans_wrap_and_ignores_stale_or_outside_window_frames() {
        let mut window = ReceiveWindow::default();
        window.see(u32::MAX);
        window.complete(u32::MAX);
        window.see(0);
        window.see(u32::MAX);
        window.see(0x8000);
        window.complete(0);
        window.see(1);
        assert_eq!(window.take(), 0);
    }
}
