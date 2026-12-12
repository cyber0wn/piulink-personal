use std::fmt;

#[derive(Clone, Copy, Debug)]
pub struct FrameRate {
    numerator: u32,
    denominator: u32,
}

impl FrameRate {
    /// The ANNOUNCE parser has already checked the client's hundredths value
    /// against the nominal frame rate. A zero selects the integer fallback.
    pub fn negotiated(nominal: u32, hundredths: u32) -> Self {
        let (numerator, denominator) = match hundredths {
            0 => (nominal, 1),
            2397 | 2398 => (24000, 1001),
            hz if hz % 2997 == 0 => (hz / 2997 * 30000, 1001),
            hz => {
                let (mut a, mut b) = (hz, 100);
                while b != 0 {
                    (a, b) = (b, a % b);
                }
                (hz / a, 100 / a)
            }
        };
        Self {
            numerator,
            denominator,
        }
    }
}

impl fmt::Display for FrameRate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.numerator, self.denominator)
    }
}
