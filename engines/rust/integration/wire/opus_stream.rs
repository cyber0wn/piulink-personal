use std::ffi::c_void;
use std::ptr;

const BAD_ARG: i32 = -1;
const INTERNAL_ERROR: i32 = -3;
// Moonlight reads at most 1400 bytes per audio datagram; reserve 24 bytes for
// the FEC repair header and mandatory PKCS#7 block padding on encrypted shards.
const MAX_OPUS_BYTES: usize = (1400 - 24) / 16 * 16 - 1;
#[repr(C)]
pub struct Format {
    pub rate: i32,
    pub channels: i32,
    pub streams: i32,
    pub coupled: i32,
    pub samples: i32,
    pub mapping: [u8; 8],
}
impl Format {
    fn pcm_len(&self) -> Option<usize> {
        if !matches!(self.rate, 8000 | 12000 | 16000 | 24000 | 48000)
            || !(1..=8).contains(&self.channels)
            || !(1..=255).contains(&self.streams)
            || self.coupled < 0
            || self.coupled > self.streams
            || self.streams + self.coupled > 255
            || self.samples <= 0
            || self.samples > self.rate * 120 / 1000
        {
            return None;
        }
        let limit = self.streams + self.coupled;
        if self.mapping[..self.channels as usize]
            .iter()
            .any(|&c| c != 255 && i32::from(c) >= limit)
        {
            return None;
        }
        Some(self.samples as usize * self.channels as usize)
    }
}
#[repr(C)]
pub struct EncoderOps {
    create: extern "C" fn(&Format, i32, &mut i32) -> *mut c_void,
    configure: extern "C" fn(*mut c_void, i32, i32) -> i32,
    destroy: extern "C" fn(*mut c_void),
    read: extern "C" fn(*mut c_void, &mut *const f32, &mut usize) -> i32,
    encode: extern "C" fn(*mut c_void, *const f32, i32, *mut u8, i32) -> i32,
    send: extern "C" fn(*mut c_void, *const u8, i32) -> i32,
}
struct Codec {
    handle: *mut c_void,
    release: extern "C" fn(*mut c_void),
}
impl Drop for Codec {
    fn drop(&mut self) {
        (self.release)(self.handle)
    }
}
#[no_mangle]
pub extern "C" fn pl_opus_encode_stream(
    fmt: &Format,
    bitrate: i32,
    ops: &EncoderOps,
    ctx: *mut c_void,
) -> i32 {
    let Some(needed) = fmt.pcm_len() else {
        return BAD_ARG;
    };
    if bitrate <= 0 {
        return BAD_ARG;
    }
    let max_bitrate = (MAX_OPUS_BYTES as i64 * fmt.rate as i64 * 8 / fmt.samples as i64)
        .clamp(1, i32::MAX as i64) as i32;
    let bitrate = bitrate.min(max_bitrate);
    let mut err = 0;
    // OPUS_APPLICATION_RESTRICTED_LOWDELAY; bitrate and CBR are set before any frame.
    let handle = (ops.create)(fmt, 2051, &mut err);
    if handle.is_null() {
        return if err != 0 { err } else { INTERNAL_ERROR };
    }
    let codec = Codec {
        handle,
        release: ops.destroy,
    };
    for (request, value) in [(4002, bitrate), (4006, 0)] {
        let status = (ops.configure)(codec.handle, request, value);
        if status != 0 {
            return status;
        }
    }
    let mut packet = [0u8; MAX_OPUS_BYTES];
    loop {
        let mut data = ptr::null();
        let mut count = 0;
        match (ops.read)(ctx, &mut data, &mut count) {
            1 => {}
            other => return other,
        }
        if data.is_null() || count < needed {
            return BAD_ARG;
        }
        let n = (ops.encode)(
            codec.handle,
            data,
            fmt.samples,
            packet.as_mut_ptr(),
            packet.len() as i32,
        );
        if n < 0 {
            return n;
        }
        if n as usize > packet.len() {
            return INTERNAL_ERROR;
        }
        let status = (ops.send)(ctx, packet.as_ptr(), n);
        if status != 0 {
            return status;
        }
    }
}

#[repr(C)]
pub struct DecoderOps {
    create: extern "C" fn(&Format, &mut i32) -> *mut c_void,
    decode: extern "C" fn(*mut c_void, *const u8, i32, *mut i16, i32, i32) -> i32,
    destroy: extern "C" fn(*mut c_void),
}
pub struct Decoder {
    codec: Codec,
    decode: extern "C" fn(*mut c_void, *const u8, i32, *mut i16, i32, i32) -> i32,
    channels: i32,
    samples: i32,
    pcm: Vec<i16>,
}
#[no_mangle]
pub extern "C" fn pl_opus_decoder_new(
    fmt: &Format,
    ops: &DecoderOps,
    err: &mut i32,
) -> *mut Decoder {
    *err = BAD_ARG;
    let Some(count) = fmt.pcm_len() else {
        return ptr::null_mut();
    };
    let handle = (ops.create)(fmt, err);
    if handle.is_null() {
        return ptr::null_mut();
    }
    let codec = Codec {
        handle,
        release: ops.destroy,
    };
    let mut pcm = Vec::new();
    if pcm.try_reserve_exact(count).is_err() {
        *err = -7;
        return ptr::null_mut();
    }
    pcm.resize(count, 0);
    *err = 0;
    Box::into_raw(Box::new(Decoder {
        codec,
        decode: ops.decode,
        channels: fmt.channels,
        samples: fmt.samples,
        pcm,
    }))
}
#[no_mangle]
pub extern "C" fn pl_opus_decode(
    dec: &mut Decoder,
    packet: *const u8,
    len: i32,
    out: &mut *const i16,
) -> i32 {
    *out = ptr::null();
    if len < 0 || (len != 0 && packet.is_null()) {
        return BAD_ARG;
    }
    // A missing packet requests Opus PLC for one negotiated audio frame.
    let n = (dec.decode)(
        dec.codec.handle,
        if len == 0 { ptr::null() } else { packet },
        len,
        dec.pcm.as_mut_ptr(),
        dec.samples,
        0,
    );
    if n <= 0 {
        return n;
    }
    if n > dec.samples {
        return INTERNAL_ERROR;
    }
    *out = dec.pcm.as_ptr();
    n * dec.channels
}
#[no_mangle]
pub unsafe extern "C" fn pl_opus_decoder_free(dec: *mut Decoder) {
    if !dec.is_null() {
        drop(Box::from_raw(dec))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pcm_shape_has_interleaved_channels_and_valid_topology() {
        let mut fmt = Format {
            rate: 48000,
            channels: 6,
            streams: 4,
            coupled: 2,
            samples: 240,
            mapping: [0, 4, 1, 5, 2, 3, 0, 0],
        };
        assert_eq!(fmt.pcm_len(), Some(1440));
        fmt.mapping[1] = 6;
        assert_eq!(fmt.pcm_len(), None);
        fmt.mapping[1] = 255;
        fmt.samples = 5760;
        assert_eq!(fmt.pcm_len(), Some(34560));
        fmt.samples += 1;
        assert_eq!(fmt.pcm_len(), None);
    }
    #[test]
    fn max_opus_payload_fits_inside_wire_mtu_with_encryption_and_fec_header() {
        assert_eq!(MAX_OPUS_BYTES, 1375);
        let padded_ciphertext = (MAX_OPUS_BYTES / 16 + 1) * 16;
        assert_eq!(padded_ciphertext, 1376);
        assert!(24 + padded_ciphertext <= 1400);

        struct Capture {
            configured_bitrate: i32,
            max_packet_cap: i32,
            calls: usize,
        }
        extern "C" fn create(_: &Format, _: i32, err: &mut i32) -> *mut c_void {
            *err = 0;
            1usize as *mut c_void
        }
        extern "C" fn configure(_: *mut c_void, req: i32, val: i32) -> i32 {
            if req == 4002 {
                assert!(val <= 2_200_000, "unclamped bitrate {val}");
            }
            0
        }
        extern "C" fn destroy(_: *mut c_void) {}
        extern "C" fn read(ctx: *mut c_void, data: &mut *const f32, count: &mut usize) -> i32 {
            static PCM: [f32; 1920] = [0.0; 1920];
            let cap = unsafe { &mut *(ctx as *mut Capture) };
            if cap.calls > 0 {
                return 0;
            }
            cap.calls += 1;
            *data = PCM.as_ptr();
            *count = PCM.len();
            1
        }
        extern "C" fn encode(_: *mut c_void, _: *const f32, _: i32, out: *mut u8, max: i32) -> i32 {
            assert_eq!(max as usize, MAX_OPUS_BYTES);
            unsafe { ptr::write_bytes(out, 0x5a, max as usize) };
            max
        }
        extern "C" fn send(ctx: *mut c_void, _: *const u8, len: i32) -> i32 {
            let cap = unsafe { &mut *(ctx as *mut Capture) };
            cap.max_packet_cap = len;
            cap.configured_bitrate = len;
            0
        }
        let fmt = Format {
            rate: 48000,
            channels: 8,
            streams: 5,
            coupled: 3,
            samples: 240,
            mapping: [0, 6, 1, 2, 3, 4, 5, 7],
        };
        let ops = EncoderOps { create, configure, destroy, read, encode, send };
        let mut cap = Capture { configured_bitrate: 0, max_packet_cap: 0, calls: 0 };
        assert_eq!(pl_opus_encode_stream(&fmt, 4_096_000, &ops, (&mut cap as *mut Capture).cast()), 0);
        assert_eq!(cap.max_packet_cap as usize, MAX_OPUS_BYTES);
    }
}
