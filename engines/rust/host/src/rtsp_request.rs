//! Common request framing for the Windows and macOS GameStream servers.
use crate::rtsp_record;
use anyhow::{ensure, Context, Result};

pub(crate) const MAX_PAYLOAD_SIZE: u32 = 65_536;

/// Reads and authenticates one client request after its header is available.
/// Each server supplies its own deadline and cancellation through read_body.
pub(crate) fn decode(
    header: [u8; rtsp_record::HEADER],
    key: &[u8; 16],
    read_body: impl FnOnce(&mut [u8]) -> Result<()>,
) -> Result<(u32, String)> {
    let length = rtsp_record::encrypted_payload_length(header[..4].try_into()?)
        .context("encrypted RTSP required")?;
    ensure!(
        (1..=MAX_PAYLOAD_SIZE).contains(&length),
        "invalid RTSP record size"
    );
    let sequence = u32::from_be_bytes(header[4..8].try_into()?);
    let mut record = header.to_vec();
    record.resize(rtsp_record::HEADER + length as usize, 0);
    read_body(&mut record[rtsp_record::HEADER..])?;
    ensure!(
        rtsp_record::open(key, false, &mut record),
        "RTSP authentication failed"
    );
    let text = std::str::from_utf8(&record[rtsp_record::HEADER..]).context("invalid RTSP text")?;
    Ok((sequence, text.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authenticates_the_request_before_returning_its_text() {
        let key = [0xa5; 16];
        let text = b"OPTIONS / RTSP/1.0\r\nCSeq: 17\r\n\r\n";
        let mut record = [vec![0; rtsp_record::HEADER], text.to_vec()].concat();
        assert!(rtsp_record::seal(&key, false, 17, &mut record));
        let (header, body) = record.split_at(rtsp_record::HEADER);
        let header = header.try_into().unwrap();
        let (sequence, decoded) = decode(header, &key, |dst| {
            dst.copy_from_slice(body);
            Ok(())
        })
        .unwrap();
        assert_eq!((sequence, decoded.as_bytes()), (17, text.as_slice()));
        assert!(decode(header, &key, |dst| {
            dst.copy_from_slice(body);
            dst[0] ^= 1;
            Ok(())
        })
        .is_err());
    }

    #[test]
    fn rejects_an_unencrypted_empty_or_oversized_record_before_reading_its_body() {
        for size in [1, 1 << 31, (1 << 31) | (MAX_PAYLOAD_SIZE + 1)] {
            let mut header = [0; rtsp_record::HEADER];
            header[..4].copy_from_slice(&size.to_be_bytes());
            assert!(decode(header, &[0; 16], |_| panic!(
                "invalid body must not be read"
            ))
            .is_err());
        }
    }
}
