use std::io::{self, ErrorKind, Write};

pub(super) struct ImageRows {
    bytes: usize,
    count: usize,
}

impl ImageRows {
    pub(super) fn new(width: u32, height: u32, pixel_bytes: usize) -> io::Result<Self> {
        let invalid = || io::Error::new(ErrorKind::InvalidData, "invalid capture image dimensions");
        let bytes = (width as usize)
            .checked_mul(pixel_bytes)
            .ok_or_else(invalid)?;
        let count = height as usize;
        if bytes == 0 || count == 0 {
            return Err(invalid());
        }
        Ok(Self { bytes, count })
    }

    /// The caller holds a readable D3D11 mapping for these rows until this call returns.
    pub(super) unsafe fn write_mapped(
        &self,
        data: *const u8,
        pitch: usize,
        out: &mut impl Write,
    ) -> io::Result<()> {
        let span = (self.count - 1)
            .checked_mul(pitch)
            .and_then(|end| end.checked_add(self.bytes));
        if data.is_null() || pitch < self.bytes || span.is_none_or(|len| len > isize::MAX as usize)
        {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "invalid mapped capture row pitch",
            ));
        }
        if pitch == self.bytes {
            return out
                .write_all(unsafe { std::slice::from_raw_parts(data, self.bytes * self.count) });
        }
        // Padding is owned by the driver and need not be initialized.
        for row in 0..self.count {
            let start = unsafe { data.add(row * pitch) };
            out.write_all(unsafe { std::slice::from_raw_parts(start, self.bytes) })?;
        }
        Ok(())
    }
}

#[test]
fn mapped_rows_validate_before_reading_and_drop_driver_padding() {
    let rows = ImageRows::new(2, 2, 1).unwrap();
    let data = [1, 2, 192, 193, 3, 4];
    let mut out = Vec::new();
    unsafe { rows.write_mapped(data.as_ptr(), 4, &mut out) }.unwrap();
    assert_eq!(out, [1, 2, 3, 4]);
    for (ptr, pitch) in [
        (std::ptr::null(), 2),
        (data.as_ptr(), 1),
        (data.as_ptr(), usize::MAX),
    ] {
        assert!(unsafe { rows.write_mapped(ptr, pitch, &mut out) }.is_err());
    }
    assert_eq!(out, [1, 2, 3, 4]);
    assert!(ImageRows::new(0, 2, 1).is_err());
    assert!(ImageRows::new(1, 0, 4).is_err());
    assert!(ImageRows::new(2, 1, usize::MAX).is_err());
}
