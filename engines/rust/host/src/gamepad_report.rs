use vigem_rust::{Ds4ButtonFlags, Ds4Dpad, Ds4ReportEx, Ds4SpecialButton, X360Button, X360Report};

pub const BACK: u32 = 0x20;
pub const GUIDE: u32 = 0x400;
pub const MAX_PADS: usize = 16;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct State {
    pub buttons: u32,
    pub triggers: [u8; 2],
    pub sticks: [i16; 4],
}

#[derive(Clone, Copy, Debug)]
pub enum Event {
    Arrive { kind: u8, capabilities: u16 },
    Remove,
    State(State),
    Touch { kind: u8, id: u32, xy: [f32; 2] },
    Motion { kind: u8, axes: [f32; 3] },
    Battery { kind: u8, percentage: u8 },
}

impl Event {
    pub fn decode(magic: u32, bytes: &[u8]) -> Option<(usize, Self)> {
        let short = |i| u16::from_le_bytes([bytes[i], bytes[i + 1]]);
        let word = |i| u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap());
        let float = |i| f32::from_bits(word(i));
        let (index, event) = match (magic, bytes.len()) {
            (12, 34) => {
                let index = usize::from(short(10));
                if index >= MAX_PADS {
                    return None;
                }
                let event = if short(12) & (1 << index) != 0 {
                    Self::State(State {
                        buttons: u32::from(short(16)) | (u32::from(short(30)) << 16),
                        triggers: [bytes[18], bytes[19]],
                        sticks: [20, 22, 24, 26].map(|i| short(i) as i16),
                    })
                } else {
                    Self::Remove
                };
                (index, event)
            }
            (0x55000004, 16) => (
                usize::from(bytes[8]),
                Self::Arrive {
                    kind: bytes[9],
                    capabilities: short(10),
                },
            ),
            (0x55000005, 28) => (
                usize::from(bytes[8]),
                Self::Touch {
                    kind: bytes[9],
                    id: word(12),
                    xy: [float(16), float(20)],
                },
            ),
            (0x55000006, 24) => (
                usize::from(bytes[8]),
                Self::Motion {
                    kind: bytes[9],
                    axes: [float(12), float(16), float(20)],
                },
            ),
            (0x55000007, 12) => (
                usize::from(bytes[8]),
                Self::Battery {
                    kind: bytes[9],
                    percentage: bytes[10],
                },
            ),
            _ => return None,
        };
        (index < MAX_PADS).then_some((index, event))
    }
}

pub fn x360(state: State) -> X360Report {
    let flags = state.buttons as u16 & 0xf7ff;
    let guide = if state.buttons & 0x200000 != 0 {
        GUIDE as u16
    } else {
        0
    };
    let [thumb_lx, thumb_ly, thumb_rx, thumb_ry] = state.sticks;
    X360Report {
        buttons: X360Button::from_bits_retain(flags | guide),
        left_trigger: state.triggers[0],
        right_trigger: state.triggers[1],
        thumb_lx,
        thumb_ly,
        thumb_rx,
        thumb_ry,
    }
}

#[test]
fn ds4_sticks_reach_both_limits_and_rest_at_the_native_center() {
    let mut pad = Ds4Report::default();
    for (value, horizontal, vertical) in [(i16::MIN, 0, 255), (0, 128, 128), (i16::MAX, 255, 0)] {
        pad.state(State { sticks: [value; 4], ..State::default() }, false);
        assert_eq!([pad.report.thumb_lx, pad.report.thumb_rx], [horizontal; 2]);
        assert_eq!([pad.report.thumb_ly, pad.report.thumb_ry], [vertical; 2]);
    }
}

pub struct Ds4Report {
    pub report: Ds4ReportEx,
    contacts: [Option<u32>; 2],
}
impl Default for Ds4Report {
    fn default() -> Self {
        let mut this = Self {
            report: Ds4ReportEx::default(),
            contacts: [None; 2],
        };
        this.report.battery_lvl = 0xff;
        this.report.battery_lvl_special = 0x1a;
        this.report.touch_packets_n = 1;
        this.motion(1, [0., 9.80665, 0.]);
        this.motion(2, [0.; 3]);
        this
    }
}

impl Ds4Report {
    pub fn state(&mut self, state: State, back_as_touchpad: bool) {
        use Ds4ButtonFlags as B;
        use Ds4Dpad as D;
        let flags = state.buttons;
        let vertical = if flags & 1 != 0 {
            -1
        } else if flags & 2 != 0 {
            1
        } else {
            0
        };
        let horizontal = if flags & 8 != 0 {
            1
        } else if flags & 4 != 0 {
            -1
        } else {
            0
        };
        let dpad = match (vertical, horizontal) {
            (-1, -1) => D::NorthWest,
            (-1, 0) => D::North,
            (-1, 1) => D::NorthEast,
            (0, -1) => D::West,
            (0, 1) => D::East,
            (1, -1) => D::SouthWest,
            (1, 0) => D::South,
            (1, 1) => D::SouthEast,
            _ => D::Neutral,
        };
        let mut buttons = vigem_rust::Ds4Buttons::new().with_dpad(dpad);
        for (bit, button) in [
            (0x10, B::OPTIONS),
            (BACK, B::SHARE),
            (0x40, B::THUMB_LEFT),
            (0x80, B::THUMB_RIGHT),
            (0x100, B::SHOULDER_LEFT),
            (0x200, B::SHOULDER_RIGHT),
            (0x1000, B::CROSS),
            (0x2000, B::CIRCLE),
            (0x4000, B::SQUARE),
            (0x8000, B::TRIANGLE),
        ] {
            if flags & bit != 0 {
                buttons |= button;
            }
        }
        [self.report.trigger_left, self.report.trigger_right] = state.triggers;
        if self.report.trigger_left != 0 {
            buttons |= B::TRIGGER_LEFT;
        }
        if self.report.trigger_right != 0 {
            buttons |= B::TRIGGER_RIGHT;
        }
        self.report.buttons = buttons;
        self.report.special = Ds4SpecialButton::empty();
        if flags & GUIDE != 0 {
            self.report.special |= Ds4SpecialButton::PS;
        }
        if flags & 0x300000 != 0 || (back_as_touchpad && flags & BACK != 0) {
            self.report.special |= Ds4SpecialButton::TOUCHPAD;
        }
        let x = |v: i16| ((32768 + i32::from(v)) >> 8) as u8;
        let y = |v: i16| ((32768 - i32::from(v)).min(65535) >> 8) as u8;
        let [lx, ly, rx, ry] = state.sticks;
        self.report.thumb_lx = x(lx);
        self.report.thumb_ly = y(ly);
        self.report.thumb_rx = x(rx);
        self.report.thumb_ry = y(ry);
    }

    pub fn motion(&mut self, kind: u8, axes: [f32; 3]) {
        let (bias, calibration) = match kind {
            1 => ([-297., -42., -512.], [1.010796, 1.014614, 1.024768]),
            2 => ([1., 0., 0.], [0.977596, 0.972370, 0.971550]),
            _ => return,
        };
        if axes.iter().any(|axis| !axis.is_finite()) {
            return;
        }
        let [x, y, z] = std::array::from_fn(|i| {
            let raw = if kind == 1 {
                (axes[i] / 9.80665) * 8192.
            } else {
                axes[i] * 16.
            };
            (((raw as i32) as f32 + bias[i]) / calibration[i]) as i16
        });
        if kind == 1 {
            [
                self.report.accel_x,
                self.report.accel_y,
                self.report.accel_z,
            ] = [x, y, z];
        } else {
            [self.report.gyro_x, self.report.gyro_y, self.report.gyro_z] = [x, y, z];
        }
    }

    pub fn touch(&mut self, kind: u8, id: u32, xy: [f32; 2]) {
        let touch = &mut self.report.current_touch;
        if kind == 7 {
            self.contacts = [None; 2];
            touch.is_up_tracking_num_1 |= 0x80;
            touch.is_up_tracking_num_2 |= 0x80;
            touch.packet_counter = touch.packet_counter.wrapping_add(1);
            return;
        }
        let existing = self
            .contacts
            .iter()
            .position(|contact| *contact == Some(id));
        let slot = match kind {
            1 if existing.is_none() => self.contacts.iter().position(Option::is_none),
            2..=4 => existing,
            _ => None,
        };
        let Some(slot) = slot else { return };
        let (tracking, coords) = if slot == 0 {
            (&mut touch.is_up_tracking_num_1, &mut touch.touch_data_1)
        } else {
            (&mut touch.is_up_tracking_num_2, &mut touch.touch_data_2)
        };
        match kind {
            1 => {
                self.contacts[slot] = Some(id);
                *tracking = tracking.wrapping_add(1) & 0x7f;
            }
            2 | 4 => {
                self.contacts[slot] = None;
                *tracking |= 0x80;
            }
            _ => {}
        }
        if kind != 4 {
            let x = (xy[0].clamp(0., 1.) * 1920.) as u16;
            let y = (xy[1].clamp(0., 1.) * 943.) as u16;
            *coords = [
                x as u8,
                ((x >> 8) as u8 & 15) | ((y as u8 & 15) << 4),
                (y >> 4) as u8,
            ];
        }
        touch.packet_counter = touch.packet_counter.wrapping_add(1);
    }

    pub fn battery(&mut self, kind: u8, percentage: u8) {
        let report = &mut *self.report;
        let special = &mut report.battery_lvl_special;
        match kind {
            2 | 3 => {
                *special = (*special & !0x10) | if kind == 3 { 0x10 } else { 0 };
                if *special & 15 > 10 {
                    *special = (*special & !15) | 5;
                }
            }
            5 => {
                *special = 0x1b;
                report.battery_lvl = 0xff;
            }
            1 | 4 => *special = 0x1f,
            _ => {}
        }
        if percentage <= 100 {
            report.battery_lvl = (u16::from(percentage) * 255 / 100) as u8;
            if *special & 0x10 != 0 && *special & 15 <= 10 {
                *special = (*special & !15) | ((percentage + 5) / 10);
            }
        }
    }
}
