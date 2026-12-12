use crate::pointer_packet::{PEN, TOUCH};

pub const VERTICAL_WHEEL: u32 = 10;
pub const HORIZONTAL_WHEEL: u32 = 0x55000001;

#[derive(Clone, Copy)]
pub struct Settings {
    pub keyboard: bool,
    pub mouse: bool,
    pub high_resolution_scrolling: bool,
}

pub struct Policy {
    settings: Settings,
    wheel_remainder: [i32; 2],
}

impl Default for Policy {
    fn default() -> Self {
        Self::new(Settings {
            keyboard: true,
            mouse: true,
            high_resolution_scrolling: true,
        })
    }
}

impl Policy {
    pub fn new(settings: Settings) -> Self {
        Self {
            settings,
            wheel_remainder: [0; 2],
        }
    }

    pub fn allows(&self, magic: u32) -> bool {
        match magic {
            3 | 4 | 0x17 => self.settings.keyboard,
            5 | 7 | 8 | 9 | VERTICAL_WHEEL | HORIZONTAL_WHEEL | TOUCH | PEN => self.settings.mouse,
            _ => true,
        }
    }

    pub fn clear_wheel_remainders(&mut self) {
        self.wheel_remainder = [0; 2];
    }

    pub fn wheel_distance(&mut self, horizontal: bool, distance: i16) -> Option<i32> {
        if !self.settings.mouse {
            return None;
        }
        let distance = i32::from(distance);
        if self.settings.high_resolution_scrolling {
            return Some(distance);
        }
        // Match Win32 WHEEL_DELTA and keep a separate signed remainder per axis.
        let remainder = &mut self.wheel_remainder[usize::from(horizontal)];
        let total = *remainder + distance;
        *remainder = total % 120;
        (total != *remainder).then_some(total - *remainder)
    }
}
