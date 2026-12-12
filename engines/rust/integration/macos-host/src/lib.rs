//! macOS capture backend for the Rust host. The helper owns the native
//! capture and encoder session. The Rust caller receives complete access units.
use std::{
    io::{self, BufReader, Read},
    path::Path,
    process::{Child, ChildStdout, Command, Stdio},
};

#[path = "../../wire/annexb.rs"]
mod annexb;
#[path = "../../wire/fec.rs"]
mod fec;
#[path = "../../wire/recovery.rs"]
mod recovery;
pub use recovery::pl_audio_encode;
#[path = "../../wire/macos_video_block.rs"]
mod video_block;
#[allow(dead_code, reason = "the common cipher also includes the receiver API")]
#[path = "../../wire/video_cipher.rs"]
mod video_cipher;
#[path = "../../wire/video_fec.rs"]
mod video_fec;
#[path = "../../wire/video_header.rs"]
mod video_header;
#[path = "../../wire/video_sender.rs"]
mod video_sender;

#[cfg(target_os = "macos")]
pub mod input;
pub mod video;

#[cfg(target_os = "macos")]
pub(crate) type Query = std::collections::HashMap<String, String>;

#[cfg(target_os = "macos")]
mod applications;
#[cfg(target_os = "macos")]
mod audio;
#[cfg(target_os = "macos")]
#[path = "../../../host/src/portable_audio_packet.rs"]
mod portable_audio_packet;
#[cfg(target_os = "macos")]
#[path = "../../wire/audio_sender.rs"]
mod audio_sender;
#[cfg(target_os = "macos")]
mod auto_unlock;
#[cfg(target_os = "macos")]
mod clipboard;
#[cfg(target_os = "macos")]
#[path = "../../../host/src/codec_support.rs"]
mod codec_support;
#[cfg(target_os = "macos")]
mod control;
#[cfg(target_os = "macos")]
#[path = "../../wire/media_crypto.rs"]
pub(crate) mod media_crypto;
#[cfg(target_os = "macos")]
mod device_access;
#[cfg(target_os = "macos")]
mod display_modes;
#[cfg(target_os = "macos")]
mod displays;
#[cfg(target_os = "macos")]
mod enrollment_transport;
#[cfg(target_os = "macos")]
mod gamepad_input;
#[cfg(target_os = "macos")]
mod gamepad_native;
#[cfg(target_os = "macos")]
#[path = "../../../host/src/identity.rs"]
#[allow(dead_code)]
mod identity;
#[cfg(target_os = "macos")]
mod microphone;
#[cfg(target_os = "macos")]
mod network;
#[cfg(target_os = "macos")]
#[path = "../../../host/src/paired_clients.rs"]
#[allow(dead_code)]
mod paired_clients;
#[cfg(target_os = "macos")]
mod server;
#[cfg(target_os = "macos")]
mod session;
#[cfg(target_os = "macos")]
mod transfer;
#[cfg(target_os = "macos")]
mod virtual_displays;

#[cfg(target_os = "macos")]
#[path = "../../wire/announce.rs"]
#[allow(dead_code)]
mod announce;
#[cfg(target_os = "macos")]
#[path = "../../wire/host_address.rs"]
#[allow(dead_code)]
mod listener;
#[cfg(target_os = "macos")]
#[path = "../../../host/src/media_udp.rs"]
#[allow(dead_code)]
mod media_udp;
#[cfg(target_os = "macos")]
#[path = "../../wire/rtsp_record.rs"]
#[allow(dead_code)]
mod rtsp_record;
#[cfg(target_os = "macos")]
#[path = "../../../host/src/rtsp_request.rs"]
mod rtsp_request;
#[cfg(target_os = "macos")]
#[path = "../../wire/rtsp_setup_target.rs"]
#[allow(dead_code)]
mod rtsp_setup_target;

/// Promotes the calling thread to Apple's user-interactive QoS class so
/// real-time capture, packetization, and control loops run on performance cores.
#[cfg(target_os = "macos")]
pub(crate) fn promote_realtime_thread() {
    // QOS_CLASS_USER_INTERACTIVE = 0x21 in macOS <sys/qos.h>.
    const QOS_CLASS_USER_INTERACTIVE: u32 = 0x21;
    extern "C" {
        fn pthread_set_qos_class_self_np(
            qos_class: u32,
            relative_priority: libc::c_int,
        ) -> libc::c_int;
    }
    let _ = unsafe { pthread_set_qos_class_self_np(QOS_CLASS_USER_INTERACTIVE, 0) };
}

/// Runs the foreground macOS Host with the application's command-line contract.
#[cfg(target_os = "macos")]
pub fn run_host() -> anyhow::Result<()> {
    server::run()
}

#[cfg(target_os = "macos")]
pub fn host_exit_status(error: &anyhow::Error) -> u8 {
    match (
        error.downcast_ref::<server::RequiredListener>(),
        error.downcast_ref::<io::Error>(),
    ) {
        (Some(listener), Some(source)) if source.kind() == io::ErrorKind::AddrInUse => {
            listener.occupied_status()
        }
        _ => 1,
    }
}

use video::{has_nal, MAX_ACCESS_UNIT_BYTES};

pub struct Capture {
    child: Child,
    output: BufReader<ChildStdout>,
    codec: video::Codec,
}

impl Capture {
    pub fn start(helper: &Path, options: &[&str]) -> io::Result<Self> {
        let mut child = Command::new(helper)
            .arg("--framed")
            .args(options)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()?;
        let output = BufReader::with_capacity(256 * 1024, child.stdout.take().expect("piped stdout"));
        let codec = options
            .windows(2)
            .filter(|args| args[0] == "--codec")
            .next_back()
            .filter(|args| args[1] == "av1")
            .map_or(video::Codec::Avc, |_| video::Codec::Av1);
        Ok(Self {
            child,
            output,
            codec,
        })
    }

    /// Reads the next complete encoded access unit. A clean helper exit
    /// returns `None`. Malformed framing and failed capture return an error.
    pub fn read_frame(&mut self) -> io::Result<Option<Vec<u8>>> {
        if let Some(frame) = read_access_unit_for_codec(&mut self.output, self.codec)? {
            return Ok(Some(frame));
        }
        let status = self.child.wait()?;
        if !status.success() {
            return Err(io::Error::other(format!(
                "macOS capture exited with {status}"
            )));
        }
        Ok(None)
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        // Release ScreenCaptureKit and the encoder if the consumer disconnects.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn read_access_unit(reader: &mut impl Read) -> io::Result<Option<Vec<u8>>> {
    read_access_unit_for_codec(reader, video::Codec::Avc)
}

pub fn read_access_unit_for_codec(
    reader: &mut impl Read,
    codec: video::Codec,
) -> io::Result<Option<Vec<u8>>> {
    let mut size = [0; 4];
    match reader.read_exact(&mut size[..1]) {
        Ok(()) => reader.read_exact(&mut size[1..])?,
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error),
    }
    let size = u32::from_be_bytes(size);
    if !(4..=MAX_ACCESS_UNIT_BYTES).contains(&size) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid video access unit length",
        ));
    }
    let mut frame = vec![0; size as usize];
    reader.read_exact(&mut frame)?;
    if codec == video::Codec::Av1 {
        video::av1_random_access(&frame)?;
    } else if !has_nal(&frame) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "missing Annex-B start code",
        ));
    }
    Ok(Some(frame))
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_frame_boundaries() {
        let first = [0, 0, 0, 1, 0x65, 42];
        let second = [0, 0, 1, 0x41, 23];
        let encoded = [[0, 0, 0, 6].as_slice(), &first, &[0, 0, 0, 5], &second].concat();
        let mut reader = encoded.as_slice();
        assert_eq!(read_access_unit(&mut reader).unwrap().unwrap(), first);
        assert_eq!(read_access_unit(&mut reader).unwrap().unwrap(), second);
        assert!(read_access_unit(&mut reader).unwrap().is_none());
    }

    #[test]
    fn av1_uses_the_same_length_framing_with_a_distinct_payload_format() {
        let av1 = [0, 0, 0, 6, 0x12, 0, 0x32, 2, 0x30, 0];
        assert!(read_access_unit(&mut av1.as_slice()).is_err());
        let mut reader = av1.as_slice();
        assert_eq!(
            read_access_unit_for_codec(&mut reader, video::Codec::Av1).unwrap(),
            Some(av1[4..].to_vec())
        );
        assert!(read_access_unit_for_codec(&mut reader, video::Codec::Av1)
            .unwrap()
            .is_none());
        let invalid = [0, 0, 0, 5, 0x12, 0, 0x32, 2, 0x30];
        assert_eq!(
            read_access_unit_for_codec(&mut invalid.as_slice(), video::Codec::Av1)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn rejects_partial_or_invalid_frames() {
        for input in [&[0, 0][..], &[0, 0, 0, 5, 0, 0, 0, 1][..]] {
            assert_eq!(
                read_access_unit(&mut &*input).unwrap_err().kind(),
                io::ErrorKind::UnexpectedEof
            );
        }
        for input in [&[255; 4][..], &[0, 0, 0, 4, 1, 2, 3, 4][..]] {
            assert_eq!(
                read_access_unit(&mut &*input).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
        }
    }
}
