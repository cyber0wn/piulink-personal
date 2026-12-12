//! Session-scoped controller state. Call only with authenticated input records.

use std::{
    io,
    time::{Duration, Instant},
};

pub(crate) const MAX_GAMEPADS: usize = 16;
const RETRY_INTERVAL: Duration = Duration::from_secs(1);
const ARRIVAL: u32 = 0x5500_0004;
const MULTI_CONTROLLER: u32 = 12;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct GamepadReport {
    pub buttons: u32,
    pub triggers: [u8; 2],
    pub sticks: [i16; 4],
}

pub(crate) trait GamepadSink {
    fn attach(&mut self, slot: usize) -> io::Result<()>;
    fn report(&mut self, slot: usize, report: &GamepadReport) -> io::Result<()>;
    fn detach(&mut self, slot: usize);
}

// The existing client wire module keeps its packet fields private for the
// portable C ABI. Keep this adapter alongside that implementation.
mod wire {
    include!("../../wire/gamepad.rs");

    use super::GamepadReport;

    pub(super) fn read(bytes: &[u8]) -> Option<(usize, u16, GamepadReport)> {
        let mut state = Pad::default();
        if !unsafe { pl_pad_read(bytes.as_ptr(), bytes.len(), &mut state) } {
            return None;
        }
        Some((
            usize::try_from(state.slot).ok()?,
            state.mask,
            GamepadReport {
                buttons: state.buttons,
                triggers: [state.lt, state.rt],
                sticks: state.axes,
            },
        ))
    }

    #[cfg(test)]
    pub(super) fn packet(slot: i16, mask: u16, report: GamepadReport) -> [u8; 34] {
        let mut payload = [0; 34];
        let state = Pad {
            slot,
            mask,
            buttons: report.buttons,
            lt: report.triggers[0],
            rt: report.triggers[1],
            axes: report.sticks,
        };
        assert_eq!(
            unsafe { pl_pad_write(payload.as_mut_ptr(), payload.len(), 7, true, &state) },
            slot
        );
        payload
    }
}

#[derive(Clone, Copy)]
enum Event {
    Arrive,
    Remove,
    State(GamepadReport),
}

fn decode(packet: &[u8]) -> Option<(usize, Event)> {
    let header = packet.get(..8)?;
    let declared = u32::from_be_bytes(header[..4].try_into().ok()?) as usize;
    if declared != packet.len() - 4 {
        return None;
    }
    let magic = u32::from_le_bytes(header[4..].try_into().ok()?);
    match (magic, packet.len()) {
        (ARRIVAL, 16) if usize::from(packet[8]) < MAX_GAMEPADS => {
            Some((usize::from(packet[8]), Event::Arrive))
        }
        (MULTI_CONTROLLER, 34) => {
            let (slot, mask, state) = wire::read(packet)?;
            if slot >= MAX_GAMEPADS {
                return None;
            }
            // The mask bit belongs to this report's slot. Other slots receive
            // their own detach reports, as in the Windows input handler.
            let event = if mask & (1 << slot) == 0 {
                Event::Remove
            } else {
                Event::State(state)
            };
            Some((slot, event))
        }
        _ => None,
    }
}

#[derive(Clone, Copy)]
enum Slot {
    Detached,
    Attached,
    RetryAt(Instant),
}

pub(crate) struct GamepadInput<S: GamepadSink> {
    sink: S,
    slots: [Slot; MAX_GAMEPADS],
    last_sequence: [Option<u32>; MAX_GAMEPADS],
}

impl<S: GamepadSink> GamepadInput<S> {
    pub(crate) fn new(sink: S) -> Self {
        Self {
            sink,
            slots: [Slot::Detached; MAX_GAMEPADS],
            last_sequence: [None; MAX_GAMEPADS],
        }
    }

    /// Returns false for records outside the supported controller wire format.
    pub(crate) fn handle_packet(&mut self, sequence: u32, packet: &[u8]) -> io::Result<bool> {
        self.handle_at(sequence, packet, Instant::now())
    }

    fn handle_at(&mut self, sequence: u32, packet: &[u8], now: Instant) -> io::Result<bool> {
        let Some((slot, event)) = decode(packet) else {
            return Ok(false);
        };
        // The control receiver admits bounded reordering for authenticated
        // packets. Apply only the newest snapshot or attachment for each slot.
        if self.last_sequence[slot].is_some_and(|previous| sequence <= previous) {
            return Ok(true);
        }
        self.last_sequence[slot] = Some(sequence);
        match event {
            Event::Remove => self.detach(slot)?,
            Event::Arrive if matches!(self.slots[slot], Slot::Attached) => (),
            Event::Arrive => self.submit(slot, GamepadReport::default(), now)?,
            Event::State(report) => self.submit(slot, report, now)?,
        }
        Ok(true)
    }

    fn submit(&mut self, slot: usize, report: GamepadReport, now: Instant) -> io::Result<()> {
        match self.slots[slot] {
            Slot::Attached => (),
            Slot::RetryAt(deadline) if now < deadline => return Ok(()),
            Slot::Detached | Slot::RetryAt(_) => {
                if let Err(error) = self.sink.attach(slot) {
                    self.sink.detach(slot);
                    self.slots[slot] = Slot::RetryAt(now + RETRY_INTERVAL);
                    return Err(error);
                }
                self.slots[slot] = Slot::Attached;
            }
        }
        if let Err(error) = self.sink.report(slot, &report) {
            let _ = self.detach(slot);
            self.slots[slot] = Slot::RetryAt(now + RETRY_INTERVAL);
            return Err(error);
        }
        Ok(())
    }

    fn detach(&mut self, slot: usize) -> io::Result<()> {
        if !matches!(self.slots[slot], Slot::Attached) {
            return Ok(());
        }
        self.slots[slot] = Slot::Detached;
        let neutral = self.sink.report(slot, &GamepadReport::default());
        self.sink.detach(slot);
        neutral
    }

    pub(crate) fn reset(&mut self) {
        for slot in 0..MAX_GAMEPADS {
            let _ = self.detach(slot);
        }
        self.slots.fill(Slot::Detached);
    }
}

impl<S: GamepadSink> Drop for GamepadInput<S> {
    fn drop(&mut self) {
        self.reset();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, rc::Rc};

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Call {
        Attach(usize),
        Report(usize, GamepadReport),
        Detach(usize),
    }

    #[derive(Default)]
    struct Recording {
        calls: Vec<Call>,
        attach_fails: bool,
        report_fails: bool,
    }

    struct FakeSink(Rc<RefCell<Recording>>);

    impl GamepadSink for FakeSink {
        fn attach(&mut self, slot: usize) -> io::Result<()> {
            let mut recording = self.0.borrow_mut();
            recording.calls.push(Call::Attach(slot));
            if recording.attach_fails {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            Ok(())
        }

        fn report(&mut self, slot: usize, report: &GamepadReport) -> io::Result<()> {
            let mut recording = self.0.borrow_mut();
            recording.calls.push(Call::Report(slot, *report));
            if recording.report_fails {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            Ok(())
        }

        fn detach(&mut self, slot: usize) {
            self.0.borrow_mut().calls.push(Call::Detach(slot));
        }
    }

    fn fixture() -> (GamepadInput<FakeSink>, Rc<RefCell<Recording>>) {
        let recording = Rc::new(RefCell::new(Recording::default()));
        (GamepadInput::new(FakeSink(recording.clone())), recording)
    }

    fn arrival(slot: u8) -> [u8; 16] {
        let mut body = [0; 16];
        body[..4].copy_from_slice(&12u32.to_be_bytes());
        body[4..8].copy_from_slice(&ARRIVAL.to_le_bytes());
        body[8] = slot;
        body[9] = 1;
        body[10..12].copy_from_slice(&0x0fu16.to_le_bytes());
        body
    }

    const NEUTRAL: GamepadReport = GamepadReport {
        buttons: 0,
        triggers: [0; 2],
        sticks: [0; 4],
    };
    const PRESSED: GamepadReport = GamepadReport {
        buttons: 0x0020_5419,
        triggers: [17, 255],
        sticks: [i16::MIN, -7, 4096, i16::MAX],
    };

    #[test]
    fn attaches_multiple_controllers_and_preserves_full_state_and_detach_order() {
        let (mut manager, recording) = fixture();
        assert!(manager.handle_packet(1, &arrival(2)).unwrap());
        assert!(manager.handle_packet(2, &arrival(2)).unwrap());
        assert!(manager
            .handle_packet(3, &wire::packet(2, 1 << 2, PRESSED))
            .unwrap());
        // Legacy peers can begin with a state packet. A zero bit for another
        // slot is not itself a detach packet for that slot.
        assert!(manager
            .handle_packet(4, &wire::packet(15, 1 << 15, PRESSED))
            .unwrap());
        assert!(manager
            .handle_packet(5, &wire::packet(2, 1 << 15, PRESSED))
            .unwrap());
        assert!(manager
            .handle_packet(6, &wire::packet(2, 1 << 15, PRESSED))
            .unwrap());
        drop(manager);
        assert_eq!(
            recording.borrow().calls,
            [
                Call::Attach(2),
                Call::Report(2, NEUTRAL),
                Call::Report(2, PRESSED),
                Call::Attach(15),
                Call::Report(15, PRESSED),
                Call::Report(2, NEUTRAL),
                Call::Detach(2),
                Call::Report(15, NEUTRAL),
                Call::Detach(15),
            ]
        );
    }

    #[test]
    fn rejects_wrong_lengths_and_indices_before_mutating_watermarks_or_devices() {
        let (mut manager, recording) = fixture();
        let mut invalid_length = wire::packet(0, 1, PRESSED);
        invalid_length[3] -= 1;
        let mut negative_slot = wire::packet(0, 1, PRESSED);
        negative_slot[10..12].copy_from_slice(&(-1i16).to_le_bytes());
        let mut too_high = wire::packet(15, 1 << 15, PRESSED);
        too_high[10..12].copy_from_slice(&16u16.to_le_bytes());
        let valid = wire::packet(0, 1, PRESSED);
        for invalid in [
            &[][..],
            &invalid_length,
            &negative_slot,
            &too_high,
            &arrival(16),
            &valid[..33],
        ] {
            assert!(!manager.handle_packet(50, invalid).unwrap());
        }
        assert!(recording.borrow().calls.is_empty());
        assert!(manager.handle_packet(1, &valid).unwrap());
        assert_eq!(
            recording.borrow().calls,
            [Call::Attach(0), Call::Report(0, PRESSED)]
        );
    }

    #[test]
    fn ordering_is_per_slot_and_cannot_restore_released_or_removed_buttons() {
        let (mut manager, recording) = fixture();
        for (number, slot, mask, report) in [
            (10, 0, 1, PRESSED),
            (20, 0, 1, NEUTRAL),
            (15, 0, 1, PRESSED),
            (16, 1, 2, PRESSED),
            (30, 0, 0, NEUTRAL),
            (25, 0, 1, PRESSED),
            (30, 0, 1, PRESSED),
        ] {
            assert!(manager
                .handle_packet(number, &wire::packet(slot, mask, report))
                .unwrap());
        }
        assert!(manager.handle_packet(28, &arrival(0)).unwrap());
        assert_eq!(
            recording.borrow().calls,
            [
                Call::Attach(0),
                Call::Report(0, PRESSED),
                Call::Report(0, NEUTRAL),
                Call::Attach(1),
                Call::Report(1, PRESSED),
                Call::Report(0, NEUTRAL),
                Call::Detach(0),
            ]
        );
        assert!(manager
            .handle_packet(31, &wire::packet(0, 1, PRESSED))
            .unwrap());
        assert_eq!(
            recording.borrow().calls[7..],
            [Call::Attach(0), Call::Report(0, PRESSED)]
        );
    }

    #[test]
    fn backs_off_attach_and_report_errors_without_affecting_other_slots() {
        let now = Instant::now();
        let (mut manager, recording) = fixture();
        recording.borrow_mut().attach_fails = true;
        let slot0 = wire::packet(0, 1, PRESSED);
        let slot1 = wire::packet(1, 2, PRESSED);
        assert_eq!(
            manager.handle_at(1, &slot0, now).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        recording.borrow_mut().attach_fails = false;
        assert!(manager
            .handle_at(2, &wire::packet(0, 0, NEUTRAL), now)
            .unwrap());
        assert!(manager.handle_at(3, &slot0, now).unwrap());
        assert!(manager.handle_at(4, &slot1, now).unwrap());
        assert_eq!(
            recording.borrow().calls,
            [
                Call::Attach(0),
                Call::Detach(0),
                Call::Attach(1),
                Call::Report(1, PRESSED),
            ]
        );

        let after = now + RETRY_INTERVAL;
        assert!(manager.handle_at(5, &slot0, after).unwrap());
        recording.borrow_mut().report_fails = true;
        assert_eq!(
            manager.handle_at(6, &slot0, after).unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
        recording.borrow_mut().report_fails = false;
        assert!(manager.handle_at(7, &slot0, after).unwrap());
        assert_eq!(
            recording.borrow().calls[4..],
            [
                Call::Attach(0),
                Call::Report(0, PRESSED),
                Call::Report(0, PRESSED),
                Call::Report(0, NEUTRAL),
                Call::Detach(0),
            ]
        );
        assert!(manager
            .handle_at(8, &slot0, after + RETRY_INTERVAL)
            .unwrap());
        manager.reset();
        assert_eq!(
            recording.borrow().calls[9..],
            [
                Call::Attach(0),
                Call::Report(0, PRESSED),
                Call::Report(0, NEUTRAL),
                Call::Detach(0),
                Call::Report(1, NEUTRAL),
                Call::Detach(1),
            ]
        );
    }
}
