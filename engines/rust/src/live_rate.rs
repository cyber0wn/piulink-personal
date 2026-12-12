use crate::Controller;

pub enum RateChange {
    Manual(u32),
    Adaptive(u32),
    Enable,
    Disable,
}

impl Controller {
    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn ceiling_kbps(&self) -> u32 {
        self.ceiling
    }

    /// Called on the encoder thread between frames. The callback applies the
    /// candidate to the driver; only its acknowledgement changes policy state.
    pub fn change_rate(
        &mut self,
        change: RateChange,
        current_bps: u32,
        vbv_bits: u32,
        encoder_ready: bool,
        submit: impl FnOnce(u32, u32) -> bool,
    ) -> bool {
        use RateChange::*;
        let kbps = match change {
            Enable => {
                self.enable(true);
                return true;
            }
            Disable if self.ceiling == 0 || current_bps / 1000 == self.ceiling => {
                self.enable(false);
                return true;
            }
            Disable => self.ceiling,
            Manual(target) | Adaptive(target) => target,
        };
        if !encoder_ready || !(500..=150_000).contains(&kbps) {
            return false;
        }
        let bps = kbps * 1000;
        let vbv = if current_bps == 0 {
            vbv_bits
        } else {
            let scaled = u64::from(vbv_bits) * u64::from(bps) / u64::from(current_bps);
            let Ok(bits) = u32::try_from(scaled) else {
                return false;
            };
            bits
        };
        if !submit(bps, vbv) {
            return false;
        }
        match change {
            Manual(_) => self.set_ceiling(kbps),
            Adaptive(_) => self.applied(kbps),
            Disable => {
                self.applied(kbps);
                self.enable(false);
            }
            Enable => unreachable!(),
        }
        true
    }
}
