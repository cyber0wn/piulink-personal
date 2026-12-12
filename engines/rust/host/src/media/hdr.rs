#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Metadata([u16; 13]);

pub(super) const CONTROL_TYPE: u16 = 0x010e;

impl Metadata {
    pub(super) fn from_luminance(max: f32, min: f32, full_frame: f32) -> Self {
        Self([
            35400,
            14600,
            8500,
            39850,
            6550,
            2300,
            15635,
            16450,
            max as u16,
            (min * 10000.0) as u16,
            0,
            0,
            full_frame as u16,
        ])
    }

    pub(super) fn payload(metadata: Option<Self>) -> [u8; 27] {
        let mut payload = [0; 27];
        if let Some(Self(fields)) = metadata {
            payload[0] = 1;
            for (field, value) in payload[1..].chunks_exact_mut(2).zip(fields) {
                field.copy_from_slice(&value.to_le_bytes());
            }
        }
        payload
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_hdr_clears_every_metadata_byte() {
        assert_eq!(Metadata::payload(None), [0; 27]);
    }

    #[test]
    fn display_luminance_is_bounded_to_the_wire_fields() {
        let metadata = Metadata::from_luminance(100_000.0, -1.0, f32::NAN);
        assert_eq!(&metadata.0[8..], &[u16::MAX, 0, 0, 0, 0]);
        assert_eq!(
            &Metadata::payload(Some(metadata))[17..21],
            &[255, 255, 0, 0]
        );
    }
}
