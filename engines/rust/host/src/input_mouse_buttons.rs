use std::collections::BTreeSet;
use std::time::{Duration, Instant};

const LEFT: u8 = 1;
const RIGHT: u8 = 3;
const ABSOLUTE_RELEASE_DELAY: Duration = Duration::from_millis(10);

struct LeftRelease {
    deadline: Instant,
    disambiguate: bool,
}

#[derive(Default)]
pub(super) struct MouseButtons {
    held: BTreeSet<u8>,
    left_release: Option<LeftRelease>,
}

impl MouseButtons {
    pub(super) fn held(&self) -> impl Iterator<Item = u8> + '_ {
        self.held.iter().copied()
    }

    pub(super) fn relative_motion(&mut self) {
        if let Some(release) = &mut self.left_release {
            release.disambiguate = false;
        }
    }

    pub(super) fn update<E>(
        &mut self,
        code: u8,
        released: bool,
        absolute: bool,
        now: Instant,
        mut emit: impl FnMut(u8, bool) -> Result<(), E>,
    ) -> Result<(), E> {
        self.poll(now, &mut emit)?;
        if code == LEFT && self.left_release.is_some() {
            if released {
                return Ok(());
            }
            // A new press must not swallow the preceding click.
            self.finish_left_release(&mut emit)?;
        }
        if self.held.contains(&code) != released {
            return Ok(());
        }
        if absolute && code == LEFT && released {
            self.left_release = Some(LeftRelease {
                deadline: now + ABSOLUTE_RELEASE_DELAY,
                disambiguate: true,
            });
            return Ok(());
        }
        self.send(code, released, &mut emit)?;
        // Moonlight may encode an absolute-pointer long press as a left-up
        // immediately followed by a right-down. Complete the right-click first.
        if absolute
            && code == RIGHT
            && !released
            && self
                .left_release
                .as_ref()
                .is_some_and(|release| release.disambiguate)
        {
            self.send(RIGHT, true, &mut emit)?;
        }
        Ok(())
    }

    pub(super) fn poll<E>(
        &mut self,
        now: Instant,
        mut emit: impl FnMut(u8, bool) -> Result<(), E>,
    ) -> Result<(), E> {
        if self
            .left_release
            .as_ref()
            .is_some_and(|release| now >= release.deadline)
        {
            self.finish_left_release(&mut emit)?;
        }
        Ok(())
    }

    pub(super) fn cancel_pending(&mut self) {
        self.left_release = None;
    }

    pub(super) fn release_all<E>(
        &mut self,
        mut emit: impl FnMut(u8, bool) -> Result<(), E>,
    ) -> Result<(), E> {
        self.cancel_pending();
        while let Some(&code) = self.held.first() {
            self.send(code, true, &mut emit)?;
        }
        Ok(())
    }

    fn finish_left_release<E>(
        &mut self,
        emit: &mut impl FnMut(u8, bool) -> Result<(), E>,
    ) -> Result<(), E> {
        self.cancel_pending();
        self.send(LEFT, true, emit)
    }

    fn send<E>(
        &mut self,
        code: u8,
        released: bool,
        emit: &mut impl FnMut(u8, bool) -> Result<(), E>,
    ) -> Result<(), E> {
        emit(code, released)?;
        if released {
            self.held.remove(&code);
        } else {
            self.held.insert(code);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absolute_long_press_releases_right_before_the_scheduled_left_up() {
        let mut buttons = MouseButtons::default();
        let mut sent = Vec::new();
        let start = Instant::now();
        let mut emit = |code, up| {
            sent.push((code, up));
            Ok::<_, ()>(())
        };
        buttons.update(LEFT, false, true, start, &mut emit).unwrap();
        buttons.update(LEFT, true, true, start, &mut emit).unwrap();
        buttons
            .update(
                RIGHT,
                false,
                true,
                start + Duration::from_millis(9),
                &mut emit,
            )
            .unwrap();
        buttons
            .poll(start + Duration::from_millis(10), &mut emit)
            .unwrap();
        buttons
            .update(
                RIGHT,
                true,
                true,
                start + Duration::from_millis(11),
                &mut emit,
            )
            .unwrap();
        assert_eq!(
            sent,
            [(LEFT, false), (RIGHT, false), (RIGHT, true), (LEFT, true)]
        );
        assert_eq!(buttons.held().count(), 0);
    }

    #[test]
    fn relative_clicks_and_session_cleanup_release_without_a_timer() {
        let mut buttons = MouseButtons::default();
        let mut sent = Vec::new();
        let now = Instant::now();
        let mut emit = |code, up| {
            sent.push((code, up));
            Ok::<_, ()>(())
        };
        buttons.update(LEFT, false, false, now, &mut emit).unwrap();
        buttons.update(LEFT, true, false, now, &mut emit).unwrap();
        assert!(buttons.left_release.is_none());
        buttons.update(LEFT, false, true, now, &mut emit).unwrap();
        buttons.update(LEFT, true, true, now, &mut emit).unwrap();
        buttons.release_all(&mut emit).unwrap();
        buttons
            .poll(now + ABSOLUTE_RELEASE_DELAY, &mut emit)
            .unwrap();
        assert_eq!(
            sent,
            [(LEFT, false), (LEFT, true), (LEFT, false), (LEFT, true)]
        );
    }

    #[test]
    fn new_press_preserves_the_previous_click_and_failed_injection_keeps_held_state() {
        let mut buttons = MouseButtons::default();
        let mut sent = Vec::new();
        let now = Instant::now();
        let mut emit = |code, up| {
            sent.push((code, up));
            Ok::<_, ()>(())
        };
        buttons.update(LEFT, false, true, now, &mut emit).unwrap();
        buttons.update(LEFT, true, true, now, &mut emit).unwrap();
        buttons.update(LEFT, false, true, now, &mut emit).unwrap();
        buttons.update(LEFT, true, true, now, &mut emit).unwrap();
        assert!(buttons
            .poll(now + ABSOLUTE_RELEASE_DELAY, |_, _| Err(()))
            .is_err());
        assert!(buttons.held().eq([LEFT]));
        buttons.release_all(&mut emit).unwrap();
        assert_eq!(
            sent,
            [(LEFT, false), (LEFT, true), (LEFT, false), (LEFT, true)]
        );
    }
}
