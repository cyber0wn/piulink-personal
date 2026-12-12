//! Absolute pointer coordinates for a captured monitor inside the Windows virtual desktop.
#[derive(Clone, Copy)]
pub struct Viewport {
    /// Physical offsets from the top-left of the virtual desktop.
    pub origin: [i32; 2],
    pub display: [i32; 2],
    pub desktop: [i32; 2],
    pub video: [u32; 2],
}

impl Viewport {
    fn scale(self) -> Option<f32> {
        let valid = |axis: usize| {
            self.video[axis] > 0
                && self.display[axis] > 0
                && self.origin[axis] >= 0
                && self.origin[axis]
                    .checked_add(self.display[axis])
                    .is_some_and(|end| end <= self.desktop[axis])
        };
        (valid(0) && valid(1)).then(|| {
            (self.video[0] as f32 / self.display[0] as f32)
                .min(self.video[1] as f32 / self.display[1] as f32)
        })
    }

    pub fn pointer_pixel(self, point: [f32; 2]) -> Option<[i32; 2]> {
        let scale = self.scale()?;
        Some(std::array::from_fn(|axis| {
            let video = self.video[axis] as f32;
            let margin = ((video - scale * self.display[axis] as f32) * 0.5).max(0.0);
            let fitted = (point[axis] * video).clamp(margin, video - margin) - margin;
            let pixel = (fitted * scale.recip()) as i32;
            self.origin[axis] + pixel.clamp(0, self.display[axis] - 1)
        }))
    }

    pub fn screen_pixel(self, virtual_origin: [i32; 2], point: [f32; 2]) -> Option<[i32; 2]> {
        let [dx, dy] = self.pointer_pixel(point)?;
        Some([
            virtual_origin[0].checked_add(dx)?,
            virtual_origin[1].checked_add(dy)?,
        ])
    }

    pub fn absolute(self, point: [i32; 2], extent: [i32; 2]) -> Option<[i32; 2]> {
        if extent.iter().any(|&value| value <= 0) {
            return None;
        }
        let scale = self.scale()?;
        let mut result = [0; 2];
        for axis in 0..2 {
            let video = self.video[axis] as f32;
            let client_scale = video / extent[axis] as f32;
            let margin = ((video - scale * self.display[axis] as f32) * 0.5).max(0.0);
            let coord = point[axis].clamp(0, extent[axis]) as f32 * client_scale;
            let fitted = coord.clamp(margin, video - margin) - margin;
            let host = fitted * scale.recip() + self.origin[axis] as f32;
            let normalized = (host * (65535.0 / self.desktop[axis] as f32)).round() as i32;
            // SendInput uses 65536 bins. At an inside edge the last bin must
            // still land on this monitor, even when another output touches it.
            let first_bin = |pixel: i32| {
                (i64::from(pixel) * 65536 + i64::from(self.desktop[axis]) - 1)
                    / i64::from(self.desktop[axis])
            };
            let lo = first_bin(self.origin[axis]) as i32;
            let hi = first_bin(self.origin[axis] + self.display[axis]) as i32 - 1;
            if lo > hi {
                return None;
            }
            result[axis] = normalized.clamp(lo, hi);
        }
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screen_pixel_preserves_signed_virtual_desktop_origin_for_negative_monitors() {
        // Left secondary monitor at [-1920..0, 0..1080] alongside primary [0..1920, 0..1080].
        let left_monitor = Viewport {
            origin: [0, 0],
            display: [1920, 1080],
            desktop: [3840, 1080],
            video: [1920, 1080],
        };
        assert_eq!(left_monitor.pointer_pixel([0.5, 0.5]), Some([960, 540]));
        assert_eq!(
            left_monitor.screen_pixel([-1920, 0], [0.5, 0.5]),
            Some([-960, 540])
        );
        assert_eq!(
            left_monitor.screen_pixel([-1920, -200], [0.0, 0.0]),
            Some([-1920, -200])
        );
    }
}
