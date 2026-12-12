mod bitstream;

use super::{Codec, DecodedFrame, Decoder, PixelFormat, MAX_ACCESS_UNIT};
use windows::{
    core::{Error, Result},
    Win32::{Foundation::E_INVALIDARG, Media::MediaFoundation::MF_E_UNSUPPORTED_FORMAT},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Packed444Format {
    /// One byte each for V, U, Y and alpha at every pixel.
    Ayuv,
    /// Little-endian U:10, Y:10, V:10 and alpha:2 in each 32-bit pixel.
    Y410,
}

impl Packed444Format {
    fn pixel(self) -> PixelFormat {
        match self {
            Self::Ayuv => PixelFormat::Ayuv,
            Self::Y410 => PixelFormat::Y410,
        }
    }
}

pub struct Packed444Frame {
    pub width: u32,
    pub height: u32,
    pub timestamp: Option<i64>,
    pub bytes: Vec<u8>,
    pub format: Packed444Format,
}

pub struct Decoder444 {
    decoder: Decoder,
    codec: Codec,
    format: Packed444Format,
    verified: bool,
}

impl Decoder444 {
    pub fn open(
        codec: Codec,
        format: Packed444Format,
        width: u32,
        height: u32,
        fps: u16,
    ) -> Result<Self> {
        Self::new(codec, format, width, height, fps, true)
            .or_else(|_| Self::open_software(codec, format, width, height, fps))
    }

    pub(crate) fn open_software(
        codec: Codec,
        format: Packed444Format,
        width: u32,
        height: u32,
        fps: u16,
    ) -> Result<Self> {
        Self::new(codec, format, width, height, fps, false)
    }

    fn new(
        codec: Codec,
        format: Packed444Format,
        width: u32,
        height: u32,
        fps: u16,
        hardware: bool,
    ) -> Result<Self> {
        Ok(Self {
            decoder: Decoder::open_mode(codec, width, height, fps, format.pixel(), hardware)?,
            codec,
            format,
            verified: false,
        })
    }

    pub fn push(&mut self, unit: &[u8], timestamp: i64) -> Result<Vec<Packed444Frame>> {
        if unit.is_empty() || unit.len() > MAX_ACCESS_UNIT {
            return Err(Error::from(E_INVALIDARG));
        }
        self.verified = bitstream::validate(self.codec, self.format, unit, self.verified)
            .filter(|&verified| verified)
            .ok_or_else(|| {
                Error::new(
                    MF_E_UNSUPPORTED_FORMAT,
                    "The source does not confirm the negotiated 4:4:4 format and bit depth",
                )
            })?;
        let frames = self.decoder.push_as::<()>(unit, timestamp)?;
        Ok(self.pack(frames))
    }

    pub(crate) fn uses_d3d11(&self) -> bool {
        self.decoder.uses_d3d11()
    }

    pub fn finish(&mut self) -> Result<Vec<Packed444Frame>> {
        let frames = self.decoder.finish_as::<()>()?;
        Ok(self.pack(frames))
    }

    fn pack(&self, frames: Vec<DecodedFrame<()>>) -> Vec<Packed444Frame> {
        frames
            .into_iter()
            .map(|frame| Packed444Frame {
                width: frame.width,
                height: frame.height,
                timestamp: frame.timestamp,
                bytes: frame.bytes,
                format: self.format,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires Windows HEVC RExt and D3D11 4:4:4 decoder surfaces"]
    fn hevc_retains_individual_chroma_values_in_real_d3d11_textures() {
        verify(
            Codec::Hevc,
            Packed444Format::Ayuv,
            include_bytes!("../../test-data/chroma444-8.hevc"),
            true,
        );
        verify(
            Codec::Hevc,
            Packed444Format::Y410,
            include_bytes!("../../test-data/chroma444-10.hevc"),
            true,
        );
    }

    #[test]
    #[ignore = "requires the Windows AV1 High 4:4:4 decoder"]
    fn av1_high_preserves_chroma_values_with_software_fallback() {
        verify(
            Codec::Av1,
            Packed444Format::Ayuv,
            include_bytes!("../../test-data/chroma444-8.obu"),
            false,
        );
        verify(
            Codec::Av1,
            Packed444Format::Y410,
            include_bytes!("../../test-data/chroma444-10.obu"),
            false,
        );
    }

    fn verify(codec: Codec, format: Packed444Format, clip: &[u8], hardware: bool) {
        let mut decoder = Decoder444::new(codec, format, 640, 360, 30, hardware)
            .unwrap_or_else(|error| panic!("{codec:?} {format:?} open failed: {error}"));
        let mut frames = decoder.push(clip, 1234).unwrap();
        frames.extend(decoder.finish().unwrap());
        assert_eq!(frames.len(), 1);
        let frame = &frames[0];
        assert_eq!(
            (frame.width, frame.height, frame.timestamp, frame.format),
            (640, 360, Some(1234), format)
        );
        assert_eq!(frame.bytes.len(), 640 * 360 * 4);
        assert_eq!(decoder.decoder.hardware_frame, hardware);
        let uv = |x: usize, y: usize| {
            let at = (y * 640 + x) * 4;
            let pixel = &frame.bytes[at..at + 4];
            match format {
                Packed444Format::Ayuv => (u16::from(pixel[1]), u16::from(pixel[0])),
                Packed444Format::Y410 => {
                    let word = u32::from_le_bytes(pixel.try_into().unwrap());
                    ((word & 1023) as u16, ((word >> 20) & 1023) as u16)
                }
            }
        };
        let factor = if format == Packed444Format::Y410 {
            4
        } else {
            1
        };
        assert_eq!(uv(32, 32), (32 * factor, 48 * factor));
        assert_eq!(uv(33, 32), (224 * factor, 48 * factor));
        assert_eq!(uv(32, 33), (32 * factor, 208 * factor));
        assert_eq!(uv(33, 33), (224 * factor, 208 * factor));
    }
}
