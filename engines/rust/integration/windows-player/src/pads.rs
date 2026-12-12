use crate::{hid_pads::HidPads, virtual_pad::VirtualPadState};
use piulink_windows_player::Input;
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};
use windows_sys::Win32::UI::Input::XboxController::{
    XInputGetState, XInputSetState, XINPUT_STATE, XINPUT_VIBRATION,
};

pub struct Pads {
    players: [Option<Pad>; 4],
    hid: HidPads,
    pending: VecDeque<Input>,
    last_poll: Option<Instant>,
    multiple: bool,
    swap_faces: bool,
    deadzone: i32,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct Pad {
    buttons: u16,
    left: u8,
    right: u8,
    axes: [i16; 4],
}

impl Pads {
    pub fn new(multiple: bool, swap_faces: bool, deadzone: u8) -> Self {
        Self {
            players: [None; 4],
            hid: HidPads::default(),
            pending: VecDeque::with_capacity(4),
            last_poll: None,
            multiple,
            swap_faces,
            deadzone: i32::from(deadzone.min(95)) * 32767 / 100,
        }
    }

    pub fn next_with_virtual(
        &mut self,
        enabled: bool,
        virtual_pad: Option<VirtualPadState>,
    ) -> Option<Input> {
        if self
            .last_poll
            .is_none_or(|time| time.elapsed() >= Duration::from_millis(8))
        {
            self.last_poll = Some(Instant::now());
            let mut current = [None; 4];
            if enabled {
                for (slot, present) in
                    current
                        .iter_mut()
                        .enumerate()
                        .take(if self.multiple { 4 } else { 1 })
                {
                    let mut raw = XINPUT_STATE::default();
                    if unsafe { XInputGetState(slot as u32, &mut raw) } != 0 {
                        continue;
                    }
                    let pad = raw.Gamepad;
                    let buttons = if self.swap_faces {
                        let flags = pad.wButtons;
                        (flags & 0x0fff) | (flags & 0x5000) << 1 | (flags & 0xa000) >> 1
                    } else {
                        pad.wButtons
                    };
                    let axes =
                        [pad.sThumbLX, pad.sThumbLY, pad.sThumbRX, pad.sThumbRY].map(|axis| {
                            if i32::from(axis).abs() <= self.deadzone {
                                0
                            } else {
                                axis
                            }
                        });
                    *present = Some(Pad {
                        buttons,
                        left: pad.bLeftTrigger,
                        right: pad.bRightTrigger,
                        axes,
                    });
                }
                let max_slots = if self.multiple { 4 } else { 1 };
                let hid_states = self.hid.poll(max_slots, self.swap_faces, self.deadzone);
                for hid_pad in hid_states {
                    let mapped = Pad {
                        buttons: hid_pad.buttons,
                        left: hid_pad.left,
                        right: hid_pad.right,
                        axes: hid_pad.axes,
                    };
                    if let Some(empty) = current.iter_mut().take(max_slots).find(|s| s.is_none()) {
                        *empty = Some(mapped);
                    }
                }
            }
            if let Some(pad) = virtual_pad {
                combine_virtual(&mut current, pad, self.multiple);
            }
            let mask = current.iter().enumerate().fold(0u16, |mask, (slot, pad)| {
                mask | (u16::from(pad.is_some()) << slot)
            });
            for (slot, (&new, &old)) in current.iter().zip(&self.players).enumerate() {
                if new == old {
                    continue;
                }
                let pad = new.unwrap_or_default();
                self.pending.push_back(Input::Gamepad {
                    slot: slot as u8,
                    mask,
                    buttons: pad.buttons,
                    left: pad.left,
                    right: pad.right,
                    axes: pad.axes,
                });
            }
            self.players = current;
        }
        self.pending.pop_front()
    }

    pub fn feedback(&self, kind: u16, payload: &[u8]) {
        if kind != 0x010b || payload.len() < 10 {
            return;
        }
        let slot = u16::from_le_bytes([payload[4], payload[5]]) as usize;
        if self.players.get(slot).is_none_or(Option::is_none) {
            return;
        }
        let motors = XINPUT_VIBRATION {
            wLeftMotorSpeed: u16::from_le_bytes([payload[6], payload[7]]),
            wRightMotorSpeed: u16::from_le_bytes([payload[8], payload[9]]),
        };
        unsafe {
            XInputSetState(slot as u32, &motors);
        }
    }
}

fn combine_virtual(current: &mut [Option<Pad>; 4], virtual_pad: VirtualPadState, multiple: bool) {
    let input = Pad {
        buttons: virtual_pad.buttons,
        left: virtual_pad.left,
        right: virtual_pad.right,
        axes: virtual_pad.axes,
    };
    if multiple {
        if let Some(slot) = current.iter_mut().find(|pad| pad.is_none()) {
            *slot = Some(input);
        }
    } else {
        let active = current[0].get_or_insert(Pad::default());
        active.buttons |= input.buttons;
        active.left = active.left.max(input.left);
        active.right = active.right.max(input.right);
        for (current, virtual_axis) in active.axes.iter_mut().zip(input.axes) {
            if virtual_axis != 0 {
                *current = virtual_axis;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn virtual_controller_preserves_physical_slots_and_merges_in_single_pad_mode() {
        let hardware = Pad {
            buttons: 0x1000,
            ..Pad::default()
        };
        let ui = VirtualPadState {
            buttons: 0x2000,
            left: 255,
            axes: [23, 40, 0, 0],
            ..Default::default()
        };
        let mut seats = [Some(hardware), None, None, None];
        combine_virtual(&mut seats, ui, true);
        assert_eq!(seats[0], Some(hardware));
        assert_eq!(seats[1].unwrap().buttons, 0x2000);
        let mut seats = [Some(hardware), None, None, None];
        combine_virtual(&mut seats, ui, false);
        let pad = seats[0].unwrap();
        assert_eq!(
            (pad.buttons, pad.left, pad.axes),
            (0x3000, 255, [23, 40, 0, 0])
        );
        assert!(seats[1].is_none());
    }
}

impl Drop for Pads {
    fn drop(&mut self) {
        for (slot, _) in self
            .players
            .iter()
            .enumerate()
            .filter(|(_, pad)| pad.is_some())
        {
            unsafe {
                XInputSetState(slot as u32, &XINPUT_VIBRATION::default());
            }
        }
    }
}
