use super::*;

mod receiver {
    include!("../../../integration/wire/session.rs");

    pub fn configuration(sdp: &[u8], channels: u8, high: bool) -> (i32, i32, [u8; 8]) {
        let (normal, hq, has_hq) = opus(sdp, usize::from(channels)).unwrap();
        let chosen = if high && has_hq { hq } else { normal };
        (chosen.streams, chosen.coupled, chosen.map)
    }
}

#[test]
#[ignore = "requires the packaged Windows opus.dll"]
fn negotiated_speakers_survive_multistream_encoding_and_decoding() {
    for channels in [2, 6, 8] {
        for high in [false, true] {
            let (standard, bitrate) = AudioLayout::standard(channels, high).unwrap();
            let custom = match channels {
                6 => AudioLayout::custom("642543210"),
                8 => AudioLayout::custom("85376543210"),
                _ => None,
            };
            for layout in std::iter::once(None).chain(custom.map(Some)) {
                let mut sdp = String::new();
                AudioLayout::describe_all(layout, &mut sdp);
                let decoded = receiver::configuration(sdp.as_bytes(), channels, high);
                for ms in [5, 10, 20, 40, 60] {
                    let tested = layout.unwrap_or(standard);
                    check_speakers(tested, bitrate, decoded, ms);
                }
            }
        }
    }
}

fn check_speakers(layout: AudioLayout, bitrate: i32, receiver: (i32, i32, [u8; 8]), ms: usize) {
    let channels = usize::from(layout.channels);
    let samples = 48 * ms;
    let encoder = unsafe { Opus::open(bitrate, layout, ms as u32) }
        .unwrap_or_else(|error| panic!("{layout:?} at {bitrate} bps, {ms} ms: {error:#}"));
    let symbol = |name: &'static [u8]| unsafe {
        GetProcAddress(*encoder._library, PCSTR::from_raw(name.as_ptr())).unwrap()
    };
    type Create = unsafe extern "C" fn(i32, i32, i32, i32, *const u8, *mut i32) -> *mut c_void;
    type Decode = unsafe extern "C" fn(*mut c_void, *const u8, i32, *mut f32, i32, i32) -> i32;
    let create: Create =
        unsafe { std::mem::transmute(symbol(b"opus_multistream_decoder_create\0")) };
    let decode: Decode = unsafe { std::mem::transmute(symbol(b"opus_multistream_decode_float\0")) };
    let destroy: Destroy =
        unsafe { std::mem::transmute(symbol(b"opus_multistream_decoder_destroy\0")) };
    let mut error = 0;
    let decoder = unsafe {
        create(
            48000,
            channels as i32,
            receiver.0,
            receiver.1,
            receiver.2.as_ptr(),
            &mut error,
        )
    };
    assert!(!decoder.is_null(), "Opus decoder creation failed: {error}");
    let mut input = vec![0f32; samples * channels];
    let mut output = vec![0f32; input.len()];
    let mut packet = [0u8; MAX_OPUS_BYTES];
    let mut packet_bytes = None;
    for speaker in 0..channels {
        let mut energy = vec![0.0; channels];
        for frame in 0..16 {
            input.fill(0.);
            for (i, interleaved) in input.chunks_exact_mut(channels).enumerate() {
                let angle =
                    (frame * samples + i) as f32 * 2. * std::f32::consts::PI * 640. / 48000.;
                interleaved[speaker] = 0.2 * angle.sin();
            }
            let bytes = unsafe {
                (encoder.encode)(
                    encoder.state,
                    input.as_ptr(),
                    samples as i32,
                    packet.as_mut_ptr(),
                    packet.len() as i32,
                )
            };
            assert!(bytes > 0);
            assert!(bytes as usize <= MAX_OPUS_BYTES);
            let encrypted_bytes = (bytes as usize / 16 + 1) * 16;
            assert!(24 + encrypted_bytes <= 1400, "oversized audio repair shard");
            assert_eq!(
                *packet_bytes.get_or_insert(bytes),
                bytes,
                "audio FEC needs equal length data shards"
            );
            let got = unsafe {
                decode(
                    decoder,
                    packet.as_ptr(),
                    bytes,
                    output.as_mut_ptr(),
                    samples as i32,
                    0,
                )
            };
            assert_eq!(got, samples as i32);
            if frame >= 8 {
                for interleaved in output.chunks_exact(channels) {
                    for (sum, value) in energy.iter_mut().zip(interleaved) {
                        *sum += value * value;
                    }
                }
            }
        }
        let signal = energy[speaker];
        assert!(
            signal > 1.
                && energy
                    .iter()
                    .enumerate()
                    .all(|(i, &e)| i == speaker || signal > 10. * e),
            "{layout:?} at {bitrate} bps, {ms} ms, speaker {speaker}: {energy:?}"
        );
    }
    unsafe { destroy(decoder) };
}
