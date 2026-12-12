use std::io::{self, Read};

use crate::{platform::VideoCodec, portable_video::MAX_ACCESS_UNIT_BYTES};

/// The Linux encoder inserts one Annex B access-unit delimiter before every
/// picture. OS pipe reads may divide start codes and may contain many pictures.
pub(super) struct AccessUnits<R> {
    input: R,
    pending: Vec<u8>,
    codec: VideoCodec,
}

impl<R: Read> AccessUnits<R> {
    pub(super) fn new(input: R, codec: VideoCodec) -> Self {
        Self {
            input,
            pending: Vec::new(),
            codec,
        }
    }

    pub(super) fn next(&mut self) -> io::Result<Option<Vec<u8>>> {
        let mut seen_delimiter = false;
        let mut scan = 0;
        loop {
            while scan + 3 < self.pending.len() {
                let start = scan;
                scan += 1;
                if self.pending[start..start + 3] != [0, 0, 1] {
                    continue;
                }
                let header = self.pending[start + 3];
                let delimiter = match self.codec {
                    VideoCodec::H264 => header & 31 == 9,
                    VideoCodec::Hevc => header >> 1 & 63 == 35,
                };
                if !delimiter {
                    continue;
                }
                if seen_delimiter {
                    let boundary = start - usize::from(start > 0 && self.pending[start - 1] == 0);
                    let remainder = self.pending.split_off(boundary);
                    return Ok(Some(std::mem::replace(&mut self.pending, remainder)));
                }
                seen_delimiter = true;
            }
            if self.pending.len() > MAX_ACCESS_UNIT_BYTES as usize {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "oversized encoder access unit",
                ));
            }
            let mut buf = [0u8; 32 * 1024];
            let count = self.input.read(&mut buf)?;
            if count == 0 {
                return Ok(seen_delimiter.then(|| std::mem::take(&mut self.pending)));
            }
            self.pending.extend_from_slice(&buf[..count]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boundaries_survive_small_pipe_reads_and_mixed_start_codes() {
        struct Small<'a>(&'a [u8]);
        impl Read for Small<'_> {
            fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
                let n = self.0.len().min(2);
                out[..n].copy_from_slice(&self.0[..n]);
                self.0 = &self.0[n..];
                Ok(n)
            }
        }
        for (codec, delimiter) in [(VideoCodec::H264, 9), (VideoCodec::Hevc, 70)] {
            let a = [0, 0, 0, 1, delimiter, 240, 0, 0, 1, 0x65, 8];
            let b = [0, 0, 1, delimiter, 240, 0, 0, 0, 1, 0x41, 17];
            let c = [0, 0, 0, 1, delimiter, 240, 0, 0, 1, 0x41, 22];
            let stream = [a.as_slice(), &b, &c].concat();
            let mut reader = AccessUnits::new(Small(&stream), codec);
            assert_eq!(reader.next().unwrap().unwrap(), a);
            assert_eq!(reader.next().unwrap().unwrap(), b);
            assert_eq!(reader.next().unwrap().unwrap(), c);
            assert!(reader.next().unwrap().is_none());
        }
    }
}
