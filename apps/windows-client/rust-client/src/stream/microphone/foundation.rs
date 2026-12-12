use super::{Failure, Transport, FRAME_BYTES, SAMPLE_RATE};
use aes_gcm::aes::Aes128;
use cbc::cipher::{block_padding::Pkcs7, BlockEncryptMut, KeyIvInit};
use opus_pure::{Application, OpusEncoder};
use std::{
    net::{SocketAddr, UdpSocket},
    sync::atomic::{AtomicU16, Ordering},
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

pub(crate) struct Session {
    key: Zeroizing<[u8; 16]>,
    key_id: u32,
    sequence: AtomicU16,
    start: Instant,
}

impl Session {
    pub(crate) fn new(key: [u8; 16], key_id: u32) -> Self {
        Self {
            key: Zeroizing::new(key),
            key_id,
            sequence: AtomicU16::new(0),
            start: Instant::now(),
        }
    }
}

pub(super) struct Sender<'a> {
    session: &'a Session,
    encoder: OpusEncoder,
    socket: UdpSocket,
    sent: bool,
}

impl<'a> Sender<'a> {
    pub(super) fn open(session: &'a Session, peer: SocketAddr) -> Result<Self, Failure> {
        let mut encoder = OpusEncoder::new(SAMPLE_RATE as i32, 1, Application::Voip)
            .map_err(|_| Failure::LocalCapture)?;
        encoder.bitrate_bps = 24_000;
        let bind = if peer.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" };
        let socket = UdpSocket::bind(bind).map_err(|_| Failure::Disconnected)?;
        socket.set_write_timeout(Some(Duration::from_millis(250))).map_err(|_| Failure::Disconnected)?;
        socket.connect(peer).map_err(|_| Failure::Disconnected)?;
        Ok(Self { session, encoder, socket, sent: false })
    }
}

impl Transport for Sender<'_> {
    fn pump(&mut self) -> Result<(), Failure> { Ok(()) }
    fn started(&self) -> bool { self.sent }
    fn take_device_name(&mut self) -> String { String::new() }

    fn send(&mut self, pcm: &[u8]) -> Result<(), Failure> {
        if pcm.len() != FRAME_BYTES {
            return Err(Failure::LocalCapture);
        }
        let mut samples = Zeroizing::new([0i16; FRAME_BYTES / 2]);
        for (sample, bytes) in samples.iter_mut().zip(pcm.chunks_exact(2)) {
            *sample = i16::from_le_bytes([bytes[0], bytes[1]]);
        }
        // Foundation uses a 12-byte little-endian microphone header and CBC-encrypted Opus.
        let mut packet = Zeroizing::new([0u8; 12 + 1200 + 16]);
        let opus_len = self.encoder.encode_s16(&samples[..], samples.len(), &mut packet[12..1212])
            .map_err(|_| Failure::LocalCapture)?;
        let seq = self.session.sequence.fetch_add(1, Ordering::Relaxed);
        packet[1] = 0x61;
        packet[2..4].copy_from_slice(&seq.to_le_bytes());
        packet[4..8].copy_from_slice(&(self.session.start.elapsed().as_millis() as u32).to_le_bytes());
        packet[8..12].copy_from_slice(&self.session.key_id.to_le_bytes());
        let mut iv = [0; 16];
        iv[..4].copy_from_slice(&self.session.key_id.wrapping_add(u32::from(seq)).to_be_bytes());
        let encrypted_len = cbc::Encryptor::<Aes128>::new((&*self.session.key).into(), (&iv).into())
            .encrypt_padded_mut::<Pkcs7>(&mut packet[12..], opus_len)
            .map_err(|_| Failure::SecureConnection)?.len();
        let len = encrypted_len + 12;
        let count = self.socket.send(&packet[..len]).map_err(|_| Failure::Disconnected)?;
        if count != len { return Err(Failure::Disconnected); }
        self.sent = true;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cbc::cipher::BlockDecryptMut;

    #[test]
    fn encrypted_loopback_decodes_after_microphone_restarts() {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        socket.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let key = [0x53; 16];
        let session = Session::new(key, 0x87654321);
        let pcm: Vec<_> = (0..FRAME_BYTES / 2).flat_map(|i| {
            let sample = ((i as f32 * 0.18).sin() * 14000.0) as i16;
            sample.to_le_bytes()
        }).collect();
        for seq in 0..2u16 {
            let mut sender = Sender::open(&session, socket.local_addr().unwrap()).unwrap();
            assert!(!sender.started());
            sender.send(&pcm).unwrap();
            assert!(sender.started());
            let mut packet = [0u8; 1500];
            let len = socket.recv(&mut packet).unwrap();
            assert_eq!(&packet[..2], &[0, 0x61]);
            assert_eq!(&packet[2..4], &seq.to_le_bytes());
            assert_eq!(&packet[8..12], &session.key_id.to_le_bytes());
            let mut iv = [0; 16];
            iv[..4].copy_from_slice(&(session.key_id + u32::from(seq)).to_be_bytes());
            let opus = cbc::Decryptor::<Aes128>::new((&key).into(), (&iv).into())
                .decrypt_padded_mut::<Pkcs7>(&mut packet[12..len]).unwrap();
            let mut decoded = [0i16; 1920];
            let count = opus_decoder::OpusDecoder::new(48_000, 2).unwrap()
                .decode(opus, &mut decoded, false).unwrap();
            assert_eq!(count, 960);
            assert!(decoded.iter().any(|&sample| sample.unsigned_abs() > 100));
        }
    }
}

