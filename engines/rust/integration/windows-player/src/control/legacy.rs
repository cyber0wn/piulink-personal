use aes_gcm::{
    aead::{consts::U16, AeadInPlace, KeyInit},
    aes::{
        cipher::{block_padding::Pkcs7, BlockEncryptMut, KeyIvInit},
        Aes128,
    },
    AesGcm,
};
use std::{io, time::Duration};
use zeroize::Zeroizing;

const RUMBLE: u16 = 0x010b;
const TERMINATION: u16 = 0x0100;
const LOSS_REPORT: u16 = 0x0201;
const INVALIDATE_REFERENCES: u16 = 0x0301;
const LOSS_REPORT_MS: u32 = 50;
const PING_MS: u32 = 100;
const SCROLL_CLICK: i32 = 120;
const LEGACY_INPUT_LIMIT: usize = 108;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Profile {
    version: (i32, i32, i32),
}

impl Profile {
    pub(super) fn new(version: (i32, i32, i32)) -> Self {
        Self { version }
    }

    fn gcm(self) -> bool {
        self.version.0 >= 7
    }

    fn input_type(self) -> u16 {
        if self.version.0 == 5 {
            0x0207
        } else {
            0x0206
        }
    }

    pub(super) fn supports_haptics(self) -> bool {
        self.version >= (7, 1, 0)
    }

    fn supports_feedback(self) -> bool {
        self.version.0 >= 6
    }

    fn periodic_ping(self) -> bool {
        self.version >= (7, 1, 415)
    }

    fn whole_scroll_clicks(self) -> bool {
        self.version >= (7, 1, 409)
    }
}

pub(super) struct Legacy {
    profile: Profile,
    iv: Zeroizing<[u8; 16]>,
    last_seen: Option<u32>,
    last_good: u32,
    scroll_remainder: i32,
}

pub(super) enum Feedback<'a> {
    Rumble(&'a [u8]),
    Terminated { graceful: bool, code: u32 },
}

impl Legacy {
    pub(super) fn new(profile: Profile, key_id: u32) -> Self {
        let mut iv = Zeroizing::new([0; 16]);
        iv[..4].copy_from_slice(&key_id.to_be_bytes());
        Self {
            profile,
            iv,
            last_seen: None,
            last_good: 0,
            scroll_remainder: 0,
        }
    }

    pub(super) fn tracks_frame(&mut self, latest_seen: Option<u32>, complete: Option<u32>) {
        if latest_seen.is_some() {
            self.last_seen = latest_seen;
        }
        if let Some(complete) = complete {
            self.last_good = complete;
        }
    }

    pub(super) fn recovery_record(&self) -> Vec<u8> {
        let last = self.last_seen.unwrap_or(0);
        let mut data = [0; 24];
        data[..8].copy_from_slice(&u64::from(last.saturating_sub(32)).to_le_bytes());
        data[8..16].copy_from_slice(&u64::from(last).to_le_bytes());
        record(INVALIDATE_REFERENCES, &data)
    }

    pub(super) fn report_period(&self) -> Duration {
        Duration::from_millis(u64::from(if self.profile.periodic_ping() {
            PING_MS
        } else {
            LOSS_REPORT_MS
        }))
    }

    pub(super) fn report(&self) -> (Vec<u8>, bool) {
        if self.profile.periodic_ping() {
            return (record(0x0200, &[4, 0, 0, 0, 0, 0, 0, 0]), true);
        }
        let mut body = [0; 32];
        body[4..8].copy_from_slice(&LOSS_REPORT_MS.to_le_bytes());
        body[8..12].copy_from_slice(&1000u32.to_le_bytes());
        body[12..20].copy_from_slice(&u64::from(self.last_good).to_le_bytes());
        body[28..32].copy_from_slice(&0x14u32.to_le_bytes());
        (record(LOSS_REPORT, &body), false)
    }

    pub(super) fn scroll_clicks(&mut self, amount: i16) -> Option<i32> {
        if !self.profile.whole_scroll_clicks() {
            return None;
        }
        Some(
            crate::pointer::pl_scroll_delta(amount, false, &mut self.scroll_remainder)
                / SCROLL_CLICK,
        )
    }

    pub(super) fn feedback<'a>(&self, packet: &'a [u8]) -> Option<Feedback<'a>> {
        if !self.profile.supports_feedback() || !(2..=34).contains(&packet.len()) {
            return None;
        }
        let kind = u16::from_le_bytes(packet[..2].try_into().ok()?);
        let body = &packet[2..];
        match kind {
            RUMBLE if body.len() >= 10 => Some(Feedback::Rumble(body)),
            TERMINATION => {
                let code = match body {
                    [low, high] => u32::from(u16::from_le_bytes([*low, *high])),
                    [a, b, c, d, ..] => u32::from_be_bytes([*a, *b, *c, *d]),
                    _ => return None,
                };
                Some(Feedback::Terminated {
                    graceful: matches!(code, 0x0100 | 0x80030023) && self.last_seen.is_some(),
                    code,
                })
            }
            _ => None,
        }
    }

    pub(super) fn input(&mut self, key: &[u8; 16], clear: &[u8]) -> io::Result<Vec<u8>> {
        if clear.is_empty() || clear.len() > LEGACY_INPUT_LIMIT {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid legacy input packet size",
            ));
        }
        let mut packet = self.profile.input_type().to_le_bytes().to_vec();
        if self.profile.gcm() {
            let sealed_length = (16 + clear.len()) as u32;
            packet.extend_from_slice(&sealed_length.to_be_bytes());
            packet.extend_from_slice(&[0; 16]);
            packet.extend_from_slice(clear);
            let (prefix, ciphertext) = packet.split_at_mut(22);
            let cipher = AesGcm::<Aes128, U16>::new(key.into());
            let tag = cipher
                .encrypt_in_place_detached((&*self.iv).into(), b"", ciphertext)
                .map_err(|_| io::Error::other("Could not encrypt legacy GCM input"))?;
            prefix[6..].copy_from_slice(&tag);
            // GFE Gen 7 derives its next IV from the ciphertext of a record of at least 16 bytes.
            if ciphertext.len() >= self.iv.len() {
                self.iv
                    .copy_from_slice(&ciphertext[ciphertext.len() - 16..]);
            }
        } else {
            let sealed_length = (clear.len() / 16 + 1) * 16;
            packet.extend_from_slice(&(sealed_length as u32).to_be_bytes());
            packet.extend_from_slice(clear);
            packet.resize(6 + sealed_length, 0);
            let ciphertext = cbc::Encryptor::<Aes128>::new(key.into(), (&*self.iv).into())
                .encrypt_padded_mut::<Pkcs7>(&mut packet[6..], clear.len())
                .map_err(|_| io::Error::other("Could not encrypt legacy CBC input"))?;
            // The original CBC cipher context carries the last block across input messages.
            self.iv
                .copy_from_slice(&ciphertext[ciphertext.len() - 16..]);
        }
        Ok(packet)
    }
}

pub(super) fn record(kind: u16, body: &[u8]) -> Vec<u8> {
    let mut packet = Vec::with_capacity(2 + body.len());
    packet.extend_from_slice(&kind.to_le_bytes());
    packet.extend_from_slice(body);
    packet
}
