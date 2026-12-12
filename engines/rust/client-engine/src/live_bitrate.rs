use piulink_wire::android_auto_bitrate::{
    pl_android_auto_bitrate_feedback_init, pl_android_auto_bitrate_feedback_step,
    pl_android_auto_bitrate_startup, FEEDBACK_STATE_BYTES, MIN_BITRATE_KBPS, ROUTE_LOCAL,
};

const SET: i32 = 1;
const READ: i32 = 2;
const ACK_TIMEOUT_MS: i64 = 8_000;

#[derive(Clone, Copy)]
pub(crate) struct VideoRateSample {
    pub kbps: i32,
    pub lost: i32,
    pub frames: i32,
}

pub(crate) struct LiveBitrate {
    feedback: [u8; FEEDBACK_STATE_BYTES],
    cap: i32,
    initial: i32,
    applied: i32,
    pending: Option<(i32, i64)>,
    unavailable: bool,
}

impl LiveBitrate {
    pub fn new(width: i32, height: i32, fps: i32, cap: i32, tuning: i32) -> Option<Self> {
        if cap < MIN_BITRATE_KBPS || !(0..=2).contains(&tuning) {
            return None;
        }
        let budgets = pl_android_auto_bitrate_startup(
            ROUTE_LOCAL,
            width,
            height,
            fps,
            0,
            false,
            tuning,
            false,
        );
        let cap = cap.min((budgets >> 32) as i32);
        let initial = (budgets as u32 as i32).min(cap);
        let mut feedback = [0; FEEDBACK_STATE_BYTES];
        // The wire API initializes and updates the complete, owned buffer.
        unsafe {
            pl_android_auto_bitrate_feedback_init(
                feedback.as_mut_ptr(),
                feedback.len(),
                false,
                initial,
                cap,
                tuning == 1,
            );
        }
        Some(Self {
            feedback,
            cap,
            initial,
            applied: 0,
            pending: None,
            unavailable: false,
        })
    }

    pub fn initial(&self) -> i32 {
        self.initial
    }

    pub fn poll(
        &mut self,
        now_ms: i64,
        sample: Option<VideoRateSample>,
        rtt_ms: i32,
    ) -> Option<(i32, i32)> {
        if let Some((_, sent)) = self.pending {
            if now_ms - sent >= ACK_TIMEOUT_MS {
                self.unavailable = true;
                self.pending = None;
                eprintln!("PiuLink live bitrate control unavailable: host did not acknowledge");
            }
            return None;
        }
        if self.unavailable {
            return None;
        }
        let command = if self.applied == 0 {
            (READ, READ)
        } else {
            let sample = sample?;
            let target = unsafe {
                pl_android_auto_bitrate_feedback_step(
                    self.feedback.as_mut_ptr(),
                    self.feedback.len(),
                    self.applied,
                    sample.kbps,
                    sample.lost,
                    sample.frames,
                    rtt_ms,
                    now_ms,
                )
            };
            if target <= 0 {
                return None;
            }
            let target = target.min(self.cap);
            if target == self.applied {
                return None;
            }
            (SET, target)
        };
        self.pending = Some((command.0, now_ms));
        Some(command)
    }

    pub fn acknowledge(&mut self, op: i32, kbps: i32) {
        if !self.pending.is_some_and(|(expected, _)| expected == op) {
            return;
        }
        self.pending = None;
        if !(500..=500_000).contains(&kbps) {
            self.unavailable = true;
            eprintln!("PiuLink live bitrate control unavailable: host returned no encoder rate");
            return;
        }
        self.applied = kbps;
        eprintln!("PiuLink live bitrate host confirmed {kbps} kbps (operation {op})");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caps_startup_and_waits_for_the_matching_host_reply() {
        let mut rate = LiveBitrate::new(1280, 720, 60, 10_000, 0).unwrap();
        assert_eq!(rate.initial(), 10_000);
        assert_eq!(rate.poll(0, None, 0), Some((READ, READ)));
        rate.acknowledge(SET, 9_000);
        assert_eq!(rate.applied, 0);
        assert_eq!(rate.poll(10, None, 0), None);
        rate.acknowledge(READ, 9_000);
        assert_eq!(rate.applied, 9_000);
        assert_eq!(rate.poll(11, None, 0), None);
    }

    #[test]
    fn missing_confirmation_disables_live_changes() {
        let mut rate = LiveBitrate::new(1920, 1080, 60, 45_000, 2).unwrap();
        assert_eq!(rate.initial(), 22_500);
        assert_eq!(rate.poll(0, None, 0), Some((READ, READ)));
        assert_eq!(rate.poll(ACK_TIMEOUT_MS, None, 0), None);
        rate.acknowledge(READ, 20_000);
        assert_eq!(rate.poll(ACK_TIMEOUT_MS + 1, None, 0), None);
        assert_eq!(rate.applied, 0);
    }

    #[test]
    fn frame_loss_reduces_balanced_rate_after_confirmed_readback() {
        let mut rate = LiveBitrate::new(1280, 720, 60, 10_000, 0).unwrap();
        assert_eq!(rate.poll(0, None, 0), Some((READ, READ)));
        rate.acknowledge(READ, 10_000);
        let lossy = VideoRateSample {
            kbps: 7_500,
            lost: 8,
            frames: 60,
        };
        assert_eq!(rate.poll(1_000, Some(lossy), 15), Some((SET, 5_500)));
        assert_eq!(rate.applied, 10_000);
        assert_eq!(rate.poll(2_000, Some(lossy), 15), None);
        rate.acknowledge(SET, 5_500);
        assert_eq!(rate.applied, 5_500);
    }
}
