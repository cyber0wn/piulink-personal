use std::{collections::VecDeque, ffi::c_void, ptr};

// The pinned Windows client budgets four decoder surfaces per queue.
const MAX_QUEUED_FRAMES: usize = 4;
const VSYNC_SLACK_MS: i32 = 3;

pub struct PacerQueue {
    frames: VecDeque<*mut c_void>,
    history: VecDeque<usize>,
    history_depth_counts: [usize; MAX_QUEUED_FRAMES + 1],
}

impl PacerQueue {
    fn new() -> Self {
        Self {
            frames: VecDeque::with_capacity(MAX_QUEUED_FRAMES),
            history: VecDeque::new(),
            history_depth_counts: [0; MAX_QUEUED_FRAMES + 1],
        }
    }

    fn advance_history(&mut self, fps: i32, low_watermark: usize) -> bool {
        // Use the previous samples before trimming or recording the new depth.
        let favorable = self.history_depth_counts[..=low_watermark]
            .iter()
            .any(|&count| count != 0);
        let window = (fps / 2).max(1) as usize;
        while self.history.len() >= window {
            let depth = self.history.pop_front().unwrap();
            self.history_depth_counts[depth] -= 1;
        }
        let depth = self.frames.len();
        self.history.push_back(depth);
        self.history_depth_counts[depth] += 1;
        favorable
    }
}

// Qt serializes all operations with the existing frame queue mutex. The
// pointers are opaque to Rust and every dropped frame is returned to FFmpeg.
#[no_mangle]
pub extern "C" fn pl_client_pacer_new() -> *mut PacerQueue {
    Box::into_raw(Box::new(PacerQueue::new()))
}

#[no_mangle]
pub unsafe extern "C" fn pl_client_pacer_free(queue: *mut PacerQueue) {
    drop(Box::from_raw(queue));
}

#[no_mangle]
pub unsafe extern "C" fn pl_client_pacer_len(queue: *const PacerQueue) -> i32 {
    (*queue).frames.len() as i32
}

#[no_mangle]
pub unsafe extern "C" fn pl_client_pacer_push(
    queue: *mut PacerQueue,
    frame: *mut c_void,
) -> *mut c_void {
    let queue = &mut *queue;
    let evicted = if queue.frames.len() == MAX_QUEUED_FRAMES {
        queue.frames.pop_front()
    } else {
        None
    };
    queue.frames.push_back(frame);
    evicted.unwrap_or(ptr::null_mut())
}

#[no_mangle]
pub unsafe extern "C" fn pl_client_pacer_pop(queue: *mut PacerQueue) -> *mut c_void {
    (*queue).frames.pop_front().unwrap_or(ptr::null_mut())
}

#[no_mangle]
pub unsafe extern "C" fn pl_client_pacer_vsync_target(
    queue: *mut PacerQueue,
    stream_fps: i32,
    display_fps: i32,
) -> i32 {
    if stream_fps >= display_fps && (*queue).advance_history(display_fps, 1) {
        3
    } else {
        1
    }
}

#[no_mangle]
pub unsafe extern "C" fn pl_client_pacer_render_target(
    queue: *mut PacerQueue,
    stream_fps: i32,
    no_buffering: bool,
) -> i32 {
    if no_buffering {
        1
    } else if (*queue).advance_history(stream_fps, 0) {
        2
    } else {
        0
    }
}

#[no_mangle]
pub extern "C" fn pl_client_pacer_wait_ms(until_vsync: i32) -> u32 {
    (until_vsync.max(VSYNC_SLACK_MS) - VSYNC_SLACK_MS) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_window_keeps_one_sample_at_one_fps() {
        let mut queue = PacerQueue::new();
        assert!(!queue.advance_history(1, 0));
        assert!(queue.advance_history(1, 0));
        assert_eq!(queue.history.len(), 1);
    }

    #[test]
    fn history_count_matches_scan_through_pressure_and_refresh_changes() {
        let mut queue = PacerQueue::new();
        let mut reference = VecDeque::<usize>::new();
        for (fps, depths, cycles) in [
            (240, &[0, 1, 4, 3, 2, 4][..], 32),
            (144, &[4, 4, 3, 2][..], 48),
            (1, &[0, 4, 1, 4][..], 1),
            (60, &[2, 4, 0, 3][..], 16),
        ] {
            for depth in depths.iter().copied().cycle().take(depths.len() * cycles) {
                for low_watermark in 0..=1 {
                    let expected = reference.iter().any(|&sample| sample <= low_watermark);
                    while reference.len() >= (fps / 2).max(1) as usize {
                        reference.pop_front();
                    }
                    reference.push_back(depth);
                    queue.frames.resize(depth, ptr::null_mut());
                    assert_eq!(queue.advance_history(fps, low_watermark), expected);
                }
            }
        }
    }
}
