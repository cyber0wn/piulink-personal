//! Color negotiation and RGB-to-YUV coefficients from Sunshine's video_colorspace.cpp.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WgcMode {
    Sdr,
    ScRgbToSdr,
    Pq,
}

impl WgcMode {
    pub fn for_output(hdr_display: bool, main10: bool) -> Self {
        match (hdr_display, main10) {
            (false, _) => Self::Sdr,
            (true, false) => Self::ScRgbToSdr,
            (true, true) => Self::Pq,
        }
    }

    pub fn method(self) -> &'static str {
        match self {
            Self::Sdr => "wgc",
            Self::ScRgbToSdr => "wgc-scrgb",
            Self::Pq => "wgc-pq",
        }
    }

    pub fn from_method(method: &str) -> Option<Self> {
        [Self::Sdr, Self::ScRgbToSdr, Self::Pq]
            .into_iter()
            .find(|mode| mode.method() == method)
    }

    pub fn captures_linear(self) -> bool {
        self != Self::Sdr
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standard {
    Rec601,
    Rec709,
    Bt2020Sdr,
    Bt2020Pq,
}

#[derive(Clone, Copy)]
pub struct Colorspace {
    pub standard: Standard,
    pub full_range: bool,
    pub bit_depth: u8,
}

impl Colorspace {
    pub fn from_client(csc: i32, dynamic_range: i32, hdr_display: bool) -> Self {
        use Standard::*;
        let mut standard = if dynamic_range > 0 && hdr_display {
            Bt2020Pq
        } else {
            match csc >> 1 {
                0 => Rec601,
                1 => Rec709,
                2 => Bt2020Sdr,
                _ => {
                    eprintln!("Unknown video colorspace in csc, falling back to Rec. 709");
                    Rec709
                }
            }
        };
        let bit_depth = match dynamic_range {
            0 => 8,
            1 => 10,
            _ => {
                eprintln!("Unknown dynamicRange value, falling back to 10-bit color depth");
                10
            }
        };
        if standard == Bt2020Sdr && bit_depth != 10 {
            eprintln!(
                "BT.2020 SDR colorspace expects 10-bit color depth, falling back to Rec. 709"
            );
            standard = Rec709;
        }
        Self {
            standard,
            full_range: csc & 1 != 0,
            bit_depth,
        }
    }

    pub fn is_hdr(self) -> bool {
        self.standard == Standard::Bt2020Pq
    }

    // FFmpeg AVColorPrimaries, AVColorTransferCharacteristic, AVColorSpace,
    // AVColorRange, and the independent swscale coefficient table identifier.
    pub fn codec(self) -> CodecColor {
        let (primaries, transfer, matrix, swscale) = match self.standard {
            Standard::Rec601 => (6, 6, 6, 5),
            Standard::Rec709 => (1, 1, 1, 1),
            Standard::Bt2020Sdr => (9, 14, 9, 9),
            Standard::Bt2020Pq => (9, 16, 9, 9),
        };
        CodecColor {
            primaries,
            transfer,
            matrix,
            range: if self.full_range { 2 } else { 1 },
            swscale,
        }
    }

    // Shader constants in Y, U, V, range_y, range_uv order. Calculate in
    // double precision and round each constant once at the shader boundary.
    pub fn vectors(self, unorm: bool) -> [f32; 16] {
        let (kr, kb) = match self.standard {
            Standard::Rec601 => (0.299, 0.114),
            Standard::Rec709 => (0.2126, 0.0722),
            Standard::Bt2020Sdr | Standard::Bt2020Pq => (0.2627, 0.0593),
        };
        let kg = 1.0 - kr - kb;
        let depth = if self.bit_depth == 10 { 10 } else { 8 };
        let max = f64::from((1 << depth) - 1);
        let scale = f64::from(1 << (depth - 8));
        let (mut ym, mut ya, mut cm, mut ca) = if self.full_range {
            (max, 0.0, max, f64::from(1 << (depth - 1)))
        } else {
            (219.0 * scale, 16.0 * scale, 224.0 * scale, 128.0 * scale)
        };
        if unorm {
            ym /= max;
            ya /= max;
            cm /= max;
            ca /= max;
        } else {
            ya += 0.5;
            ca += 0.5;
        }
        [
            kr * ym,
            kg * ym,
            kb * ym,
            ya,
            -0.5 * kr / (1.0 - kb) * cm,
            -0.5 * kg / (1.0 - kb) * cm,
            0.5 * cm,
            ca,
            0.5 * cm,
            -0.5 * kg / (1.0 - kr) * cm,
            -0.5 * kb / (1.0 - kr) * cm,
            ca,
            1.0,
            0.0,
            1.0,
            0.0,
        ]
        .map(|v| v as f32)
    }
}

pub struct CodecColor {
    pub primaries: u8,
    pub transfer: u8,
    pub matrix: u8,
    pub range: u8,
    pub swscale: u8,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wgc_capture_precision_is_independent_of_sdr_stream_depth() {
        for (hdr_display, main10, method, linear, pq) in [
            (false, false, "wgc", false, false),
            (false, true, "wgc", false, false),
            (true, false, "wgc-scrgb", true, false),
            (true, true, "wgc-pq", true, true),
        ] {
            let mode = WgcMode::for_output(hdr_display, main10);
            assert_eq!(mode.method(), method);
            assert_eq!(WgcMode::from_method(method), Some(mode));
            assert_eq!(mode.captures_linear(), linear);
            let encoded = Colorspace::from_client(2, i32::from(main10), mode == WgcMode::Pq);
            assert_eq!(encoded.is_hdr(), pq);
            assert_eq!(encoded.bit_depth, if main10 { 10 } else { 8 });
        }
    }
}
