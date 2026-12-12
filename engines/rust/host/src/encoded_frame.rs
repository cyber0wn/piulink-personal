use crate::video_control::RateRequest;
use anyhow::{ensure, Context, Result};
use std::io::{BufRead, Read};
use std::time::Duration;

pub struct EncodedFrame {
    pub data: Vec<u8>,
    pub key: bool,
    pub recovered: bool,
    pub native_index: Option<u64>,
    pub skipped_before: u32,
    pub pts: Option<Duration>,
    pub rate_ack: Option<(RateRequest, u32)>,
    pub target_update: Option<u32>,
}

impl EncodedFrame {
    // FFmpeg emits stats_mux_pre for the final AVPacket, after bitstream
    // filters and before the data muxer writes this packet to stdout.
    pub fn read(
        meta: &mut impl BufRead,
        payload: &mut impl Read,
        max: usize,
    ) -> Result<Option<Self>> {
        let mut line = String::new();
        let mut skipped = 0u32;
        let mut rate_ack = None;
        let mut target_update = None;
        loop {
            line.clear();
            if meta.read_line(&mut line)? == 0 {
                return Ok(None);
            }
            if line.starts_with("NVENC: created encoder preset ")
                || line.starts_with("Desktop capture requested an initial cursor wake")
            {
                eprint!("{line}");
                continue;
            }
            if let Some(words) = line.trim_end().strip_prefix("PLRATE ") {
                let (requested, applied) = words
                    .split_once(' ')
                    .context("incomplete encoder rate reply")?;
                rate_ack = Some((RateRequest::Manual(requested.parse()?), applied.parse()?));
                continue;
            }
            if let Some(words) = line.trim_end().strip_prefix("PLADAPT ") {
                let mut fields = words.split_ascii_whitespace();
                let on = match fields.next() {
                    Some("1") => true,
                    Some("0") => false,
                    _ => anyhow::bail!("invalid adaptive request"),
                };
                let state = fields.next().context("missing adaptive state")?.parse()?;
                let target = fields.next().context("missing adaptive target")?.parse()?;
                ensure!(fields.next().is_none(), "unexpected adaptive metadata");
                rate_ack = Some((RateRequest::Adaptive(on), state));
                if state != 0 {
                    target_update = Some(target);
                }
                continue;
            }
            if let Some(kbps) = line.trim_end().strip_prefix("PLAUTORATE ") {
                target_update = Some(kbps.parse()?);
                continue;
            }
            let Some(fields) = line.trim_end().strip_prefix("PLFRAME ") else {
                continue;
            };
            let mut fields = fields.split_ascii_whitespace();
            let size = fields.next().context("missing frame size")?;
            let flag = fields.next().context("missing frame flag")?;
            let pts = match (fields.next(), fields.next()) {
                (None, None) => None,
                (Some("N/A"), Some(_)) => None,
                (Some(ticks), Some(base)) => {
                    let (num, den) = base.split_once('/').context("invalid packet time base")?;
                    let (num, den) = (num.parse::<u32>()?, den.parse::<u32>()?);
                    ensure!(num != 0 && den != 0, "invalid packet time base");
                    let ticks = ticks.parse::<i64>()?;
                    if ticks < 0 {
                        None
                    } else {
                        let nanos =
                            ticks as u128 * u128::from(num) * 1_000_000_000 / u128::from(den);
                        Some(Duration::from_nanos(nanos.try_into()?))
                    }
                }
                _ => anyhow::bail!("incomplete encoder timestamp"),
            };
            let native_index = fields.next().map(str::parse::<u64>).transpose()?;
            ensure!(fields.next().is_none(), "unexpected encoder metadata");
            let size: usize = size.parse()?;
            ensure!(size != 0, "empty encoder packet");
            let key = match flag {
                "K" => true,
                "N" | "R" => false,
                _ => anyhow::bail!("unknown encoded packet flag"),
            };
            if size > max {
                let bytes = std::io::copy(&mut payload.take(size as u64), &mut std::io::sink())?;
                ensure!(bytes == size as u64, "truncated oversized encoder packet");
                skipped = skipped
                    .checked_add(1)
                    .context("too many oversized packets")?;
                continue;
            }
            let mut data = vec![0; size];
            payload
                .read_exact(&mut data)
                .context("incomplete encoded packet")?;
            return Ok(Some(Self {
                data,
                key,
                recovered: flag == "R",
                native_index,
                skipped_before: skipped,
                rate_ack,
                target_update,
                pts,
            }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn associates_invalidation_with_its_exact_native_picture() {
        let mut meta = &b"PLFRAME 1 R 12 1/1000000 20\nPLFRAME 2 R 13 1/1000000 21\nPLFRAME 1 N 14 1/1000000 22\n"[..];
        let mut bytes = &b"abcd"[..];
        let repaired = EncodedFrame::read(&mut meta, &mut bytes, 1)
            .unwrap()
            .unwrap();
        assert!(repaired.recovered && !repaired.key);
        assert_eq!(repaired.native_index, Some(20));
        let next = EncodedFrame::read(&mut meta, &mut bytes, 1)
            .unwrap()
            .unwrap();
        assert_eq!(next.skipped_before, 1);
        assert_eq!(next.native_index, Some(22));
        assert!(!next.recovered);
    }

    #[test]
    fn reports_only_confirmed_adaptive_targets_with_the_next_delivered_frame() {
        let mut meta = &b"PLADAPT 1 2 13000\nPLFRAME 4 K\nPLAUTORATE 7800\nPLFRAME 1 N\nPLADAPT 0 0 7800\nPLFRAME 1 N\nPLADAPT 0 1 13000\nPLFRAME 1 K\n"[..];
        let mut bytes = &b"skipabc"[..];
        let mut next = || {
            EncodedFrame::read(&mut meta, &mut bytes, 1)
                .unwrap()
                .unwrap()
        };
        let applied = next();
        assert_eq!(applied.skipped_before, 1);
        assert_eq!(applied.rate_ack, Some((RateRequest::Adaptive(true), 2)));
        assert_eq!(applied.target_update, Some(7800));
        let declined = next();
        assert_eq!(declined.rate_ack, Some((RateRequest::Adaptive(false), 0)));
        assert_eq!(declined.target_update, None);
        let restored = next();
        assert_eq!(restored.rate_ack, Some((RateRequest::Adaptive(false), 1)));
        assert_eq!(restored.target_update, Some(13000));
    }

    #[test]
    fn preserves_time_gaps_and_checks_the_muxer_time_base() {
        let mut meta = &b"PLFRAME 1 K 0 1/90000\nPLFRAME 1 N 135000 1/90000\n"[..];
        let mut bytes = &b"ab"[..];
        assert_eq!(
            EncodedFrame::read(&mut meta, &mut bytes, 1)
                .unwrap()
                .unwrap()
                .pts,
            Some(Duration::ZERO)
        );
        assert_eq!(
            EncodedFrame::read(&mut meta, &mut bytes, 1)
                .unwrap()
                .unwrap()
                .pts,
            Some(Duration::from_millis(1500))
        );
        for bad in ["0 1/0", "4", "11 0/1000", "4 1/90000 extra"] {
            let metadata = format!("PLFRAME 1 K {bad}\n");
            assert!(EncodedFrame::read(&mut metadata.as_bytes(), &mut &b"a"[..], 1).is_err());
        }
    }

    #[test]
    fn discards_oversized_packets_and_preserves_the_next_frame_number() {
        let mut meta = &b"PLFRAME 9 K\nPLFRAME 7 N\nPLFRAME 2 K\n"[..];
        let mut data = &b"123456789abcdefgOK"[..];
        let next = EncodedFrame::read(&mut meta, &mut data, 6)
            .unwrap()
            .unwrap();
        assert_eq!(next.skipped_before, 2);
        assert!(next.key);
        assert_eq!(next.data, b"OK");
    }

    #[test]
    fn emits_the_final_packet_without_a_following_delimiter() {
        let mut meta = &b"Library diagnostic\nPLFRAME 3 K\nPLFRAME 2 N\n"[..];
        let mut data = &b"abcde"[..];
        let first = EncodedFrame::read(&mut meta, &mut data, 3)
            .unwrap()
            .unwrap();
        assert!(first.key);
        assert_eq!(first.data, b"abc");
        let last = EncodedFrame::read(&mut meta, &mut data, 3)
            .unwrap()
            .unwrap();
        assert!(!last.key);
        assert_eq!(last.data, b"de");
        assert!(EncodedFrame::read(&mut meta, &mut data, 3)
            .unwrap()
            .is_none());
        for bad in ["PLFRAME 0 K", "PLFRAME 5 K", "PLFRAME 2 X", "PLFRAME 1 N"] {
            assert!(EncodedFrame::read(&mut bad.as_bytes(), &mut &b""[..], 4).is_err());
        }
    }
}
