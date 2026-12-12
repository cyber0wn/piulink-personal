#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Hover,
    Down,
    Up,
    Move,
    Cancel,
    Buttons,
    Leave,
    CancelAll,
}

impl Event {
    pub fn has_position(self) -> bool {
        matches!(self, Self::Hover | Self::Down | Self::Move)
    }
}

pub const TOUCH: u32 = 0x55000002;
pub const PEN: u32 = 0x55000003;
pub const IN_RANGE: u32 = 0x0002;
pub const IN_CONTACT: u32 = 0x0004;
const CANCELED: u32 = 0x8000;
const DOWN: u32 = 0x10000;
pub const UPDATE: u32 = 0x20000;
const UP: u32 = 0x40000;

#[derive(Clone, Copy, Debug)]
pub enum Tool {
    Touch {
        id: u32,
        area: [f32; 2],
    },
    Pen {
        tool: u8,
        buttons: u8,
        tilt: Option<u8>,
    },
}

#[derive(Clone, Copy, Debug)]
pub struct Packet {
    pub event: Event,
    pub tool: Tool,
    pub point: [f32; 2],
    pub pressure: f32,
    pub rotation: Option<u16>,
}

impl Packet {
    pub fn decode(body: &[u8]) -> Option<Self> {
        let body: &[u8; 36] = body.try_into().ok()?;
        let short = |at| u16::from_le_bytes([body[at], body[at + 1]]);
        let word = |at| u32::from_le_bytes([body[at], body[at + 1], body[at + 2], body[at + 3]]);
        let unit = |at| {
            let value = f32::from_bits(word(at));
            if value.is_nan() {
                0.0
            } else {
                value.clamp(0.0, 1.0)
            }
        };
        let event = match body[8] {
            0 => Event::Hover,
            1 => Event::Down,
            2 => Event::Up,
            3 => Event::Move,
            4 => Event::Cancel,
            5 => Event::Buttons,
            6 => Event::Leave,
            7 => Event::CancelAll,
            _ => return None,
        };
        let (tool, offset, rotation) = match word(4) {
            TOUCH => (
                Tool::Touch {
                    id: word(12),
                    area: [unit(28), unit(32)],
                },
                16,
                short(10),
            ),
            PEN => (
                Tool::Pen {
                    tool: body[9],
                    buttons: body[10],
                    tilt: (body[26] != 255).then(|| body[26].min(90)),
                },
                12,
                short(24),
            ),
            _ => return None,
        };
        let point = if event.has_position() {
            let point = [word(offset), word(offset + 4)].map(f32::from_bits);
            if !point.iter().all(|value| value.is_finite()) {
                return None;
            }
            point.map(|value| value.clamp(0.0, 1.0))
        } else {
            [0.0; 2]
        };
        Some(Self {
            event,
            tool,
            point,
            pressure: unit(offset + 8),
            rotation: (rotation != u16::MAX).then(|| rotation % 360),
        })
    }
}

#[derive(Clone, Copy, Default)]
pub struct Contact {
    pub point: [i32; 2],
    pub flags: u32,
}

impl Contact {
    pub fn active(self) -> bool {
        self.flags & IN_RANGE != 0
    }

    pub fn in_contact(self) -> bool {
        self.flags & IN_CONTACT != 0
    }

    pub fn apply(&mut self, event: Event, point: [i32; 2]) -> bool {
        if !self.active() && !matches!(event, Event::Hover | Event::Down) {
            return false;
        }
        let in_contact = self.in_contact();
        self.flags = match event {
            Event::Hover if in_contact => return false,
            Event::Hover => IN_RANGE | UPDATE,
            Event::Move | Event::Down => IN_RANGE | IN_CONTACT | if in_contact { UPDATE } else { DOWN },
            Event::Up if in_contact => UP,
            Event::Leave if in_contact => CANCELED | UP,
            Event::Up | Event::Leave => UPDATE,
            Event::Cancel | Event::CancelAll => CANCELED | if in_contact { UP } else { UPDATE },
            Event::Buttons => (self.flags & (IN_RANGE | IN_CONTACT)) | UPDATE,
        };
        if event.has_position() {
            self.point = point;
        }
        true
    }

    pub fn refresh(&mut self) {
        self.flags = (self.flags & (IN_RANGE | IN_CONTACT)) | UPDATE;
    }
}

pub fn pen_tilt(tilt: u8, rotation: u16) -> [i32; 2] {
    let (rx, ry) = (-f64::from(rotation)).to_radians().sin_cos();
    let (r, z) = f64::from(tilt).to_radians().sin_cos();
    [
        (rx * r).atan2(z).to_degrees() as i32,
        (ry * r).atan2(z).to_degrees() as i32,
    ]
}

pub fn touch_size(area: [f32; 2], rotation: Option<u16>, display: [i32; 2]) -> [f32; 2] {
    let minor = if area[1] == 0.0 { area[0] } else { area[1] };
    let angle = f32::from(rotation.unwrap_or(45)).to_radians();
    let (sin, cos) = angle.sin_cos();
    let major = (cos * display[0] as f32).hypot(sin * display[1] as f32) * area[0];
    let minor = (sin * display[0] as f32).hypot(cos * display[1] as f32) * minor;
    // Project both axes onto screen axes so rotation cannot invert the rectangle.
    [
        cos.abs() * major + sin.abs() * minor,
        sin.abs() * major + cos.abs() * minor,
    ]
}
