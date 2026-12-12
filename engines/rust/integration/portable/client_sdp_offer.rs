use std::{
    ffi::{c_char, c_void, CStr},
    io::{self, Write},
    ptr,
};

const CLIENT_AUDIO_ENCRYPTION: u32 = 0x01;
const CLIENT_VIDEO_ENCRYPTION: u32 = 0x02;
const CONTROL_V2: u32 = 0x01;
const VIDEO_ENCRYPTION: u32 = 0x02;
const AUDIO_ENCRYPTION: u32 = 0x04;
const SLOW_OPUS: u32 = 0x08;
const ARBITRARY_AUDIO_DURATION: u32 = 0x10;
const HEVC_FORMATS: u32 = 0x0f00;
const AV1_FORMATS: u32 = 0xf000;
const YUV444_FORMATS: u32 = 0xcc04;

#[derive(Clone, Copy)]
enum OfferStyle {
    Desktop,
    Android,
}

#[repr(C)]
pub struct Configuration {
    pub version: [i32; 4],
    pub client_version: i32,
    pub width: i32,
    pub height: i32,
    pub fps: i32,
    pub bitrate: i32,
    pub packet_size: i32,
    pub encryption_header: i32,
    pub refresh_rate: i32,
    pub color_space: i32,
    pub color_range: i32,
    pub channels: i32,
    pub channel_mask: i32,
    pub rtsp_port: u16,
    pub video_port: u16,
    pub video_format: u32,
    pub video_capabilities: u32,
    pub audio_capabilities: u32,
    pub encryption_supported: u32,
    pub encryption_requested: u32,
    pub encryption_enabled: u32,
    pub client_encryption: u32,
    pub ipv4: bool,
    pub local: bool,
    pub high_quality_surround: bool,
    pub decoder_invalidation: bool,
}

#[repr(C)]
pub struct Effects {
    pub packet_size: i32,
    pub encryption_enabled: u32,
    pub audio_duration: i32,
    pub warnings: u32,
    pub audio_encryption: bool,
    pub high_quality_surround: bool,
}

#[derive(Default)]
struct Sdp(Vec<u8>);

impl Write for Sdp {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0
            .try_reserve(bytes.len())
            .map_err(|_| io::ErrorKind::OutOfMemory)?;
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Sdp {
    fn attr(
        &mut self,
        key: impl std::fmt::Display,
        value: impl std::fmt::Display,
    ) -> io::Result<()> {
        write!(self, "a={key}:{value} \r\n")
    }
}

fn build(c: &Configuration, address: &str, style: OfferStyle) -> io::Result<(Sdp, Effects)> {
    let version = (c.version[0], c.version[1], c.version[2]);
    let major = version.0;
    let sunshine = c.version[3] < 0;
    let mut sdp = Sdp::default();
    write!(
        sdp,
        "v=0\r\no=android 0 {} IN {} {}\r\ns=NVIDIA Streaming Client\r\n",
        c.client_version,
        if c.ipv4 { "IPv4" } else { "IPv6" },
        address
    )?;
    if sdp.0.len() >= 128 {
        return Err(io::ErrorKind::InvalidInput.into());
    }

    let mut effects = Effects {
        packet_size: c.packet_size,
        encryption_enabled: c.encryption_enabled,
        audio_duration: 5,
        warnings: 0,
        audio_encryption: false,
        high_quality_surround: false,
    };
    if sunshine {
        sdp.attr("x-ml-general.featureFlags", 3)?;
        effects.encryption_enabled |= c.encryption_supported & CONTROL_V2;
        for (server_bit, client_bit, warning) in [
            (VIDEO_ENCRYPTION, CLIENT_VIDEO_ENCRYPTION, 1),
            (AUDIO_ENCRYPTION, CLIENT_AUDIO_ENCRYPTION, 2),
        ] {
            if c.client_encryption & client_bit != 0 {
                effects.encryption_enabled |= c.encryption_supported & server_bit;
            } else if c.encryption_requested & server_bit != 0 {
                effects.encryption_enabled |= server_bit;
                effects.warnings |= warning;
            }
        }
        sdp.attr("x-ss-general.encryptionEnabled", effects.encryption_enabled)?;
        if matches!(style, OfferStyle::Desktop) {
            sdp.attr(
                "x-ss-video[0].chromaSamplingType",
                u8::from(c.video_format & YUV444_FORMATS != 0),
            )?;
        }
    }

    if effects.encryption_enabled & VIDEO_ENCRYPTION != 0 {
        if c.packet_size % 16 != 0
            || c.encryption_header <= 0
            || c.encryption_header % 16 != 0
            || c.packet_size <= c.encryption_header
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        effects.packet_size -= c.encryption_header;
    }
    for (name, number) in [
        ("x-nv-video[0].clientViewportWd", c.width),
        ("x-nv-video[0].clientViewportHt", c.height),
        ("x-nv-video[0].maxFPS", c.fps),
        ("x-nv-video[0].packetSize", effects.packet_size),
        ("x-nv-video[0].rateControlMode", 4),
        ("x-nv-video[0].timeoutLengthMs", 7000),
        ("x-nv-video[0].framesWithInvalidRefThreshold", 0),
    ] {
        sdp.attr(name, number)?;
    }

    let mut bitrate = (f64::from(c.bitrate) * 0.80) as i32;
    if !c.local && bitrate > 500 {
        bitrate -= 500;
    }
    bitrate = bitrate.min(100_000);
    if major >= 5 {
        for key in [
            "x-nv-video[0].initialBitrateKbps",
            "x-nv-video[0].initialPeakBitrateKbps",
            "x-nv-vqos[0].bw.minimumBitrateKbps",
            "x-nv-vqos[0].bw.maximumBitrateKbps",
        ] {
            sdp.attr(key, bitrate)?;
        }
        if sunshine {
            sdp.attr("x-ml-video.configuredBitrateKbps", c.bitrate as u32)?;
        }
    } else {
        if !c.local {
            sdp.attr("x-nv-video[0].averageBitrate", 4)?;
            sdp.attr("x-nv-video[0].peakBitrate", 4)?;
        }
        sdp.attr("x-nv-vqos[0].bw.minimumBitrate", bitrate)?;
        sdp.attr("x-nv-vqos[0].bw.maximumBitrate", bitrate)?;
    }
    sdp.attr("x-nv-vqos[0].fec.enable", 1)?;
    sdp.attr("x-nv-vqos[0].videoQualityScoreUpdateTime", 5000)?;
    sdp.attr("x-nv-vqos[0].qosTrafficType", if c.local { 5 } else { 0 })?;
    sdp.attr("x-nv-aqos.qosTrafficType", if c.local { 4 } else { 0 })?;

    match major {
        3 => {
            sdp.attr("x-nv-general.serverAddress", address)?;
            sdp.attr("x-nv-general.featureFlags", "BwAA")?;
            for index in 0..4 {
                sdp.attr(format_args!("x-nv-video[{index}].transferProtocol"), "AQAA")?;
            }
            for index in 0..4 {
                sdp.attr(
                    format_args!("x-nv-video[{index}].rateControlMode"),
                    if index == 0 { "BAAA" } else { "BQAA" },
                )?;
            }
            sdp.attr("x-nv-vqos[0].bw.flags", 14083)?;
            for index in 0..4 {
                sdp.attr(
                    format_args!("x-nv-vqos[{index}].videoQosMaxConsecutiveDrops"),
                    0,
                )?;
            }
        }
        4 => {
            let mut url = Sdp::default();
            write!(url, "rtsp://{}:{}", address, c.rtsp_port)?;
            // The native Gen 4 field was built in a 92-byte C buffer.
            sdp.write_all(b"a=x-nv-general.serverAddress:")?;
            sdp.write_all(&url.0[..url.0.len().min(91)])?;
            sdp.write_all(b" \r\n")?;
        }
        _ => {
            if version >= (7, 1, 431) {
                effects.audio_encryption = c.client_encryption & CLIENT_AUDIO_ENCRYPTION != 0
                    || effects.encryption_enabled & AUDIO_ENCRYPTION != 0;
                sdp.attr(
                    "x-nv-general.featureFlags",
                    if effects.audio_encryption { 0xa7 } else { 0x87 },
                )?;
                sdp.attr("x-nv-general.useReliableUdp", 13)?;
                sdp.attr("x-nv-vqos[0].fec.minRequiredFecPackets", 2)?;
                sdp.attr("x-nv-vqos[0].bllFec.enable", 0)?;
            } else {
                sdp.attr("x-nv-general.useReliableUdp", 1)?;
                sdp.attr("x-nv-ri.useControlChannel", 1)?;
                sdp.attr(
                    "x-nv-vqos[0].fec.repairPercent",
                    if c.width >= 3840 && c.height >= 2160 {
                        5
                    } else {
                        20
                    },
                )?;
            }
            let drc = version >= (7, 1, 446) && (c.width < 720 || c.height < 540);
            sdp.attr("x-nv-vqos[0].drc.enable", u8::from(drc))?;
            if drc {
                sdp.attr("x-nv-vqos[0].drc.tableType", 2)?;
            }
            sdp.attr("x-nv-general.enableRecoveryMode", 0)?;
        }
    }

    if major >= 4 {
        sdp.attr(
            "x-nv-video[0].videoEncoderSlicesPerFrame",
            (c.video_capabilities >> 24).max(1),
        )?;
        if c.video_format & AV1_FORMATS != 0 {
            sdp.attr("x-nv-vqos[0].bitStreamFormat", 2)?;
        } else if c.video_format & HEVC_FORMATS != 0 {
            sdp.attr("x-nv-clientSupportHevc", 1)?;
            sdp.attr("x-nv-vqos[0].bitStreamFormat", 1)?;
            if version < (7, 1, 408) {
                effects.warnings |= 4;
                sdp.attr("x-nv-video[0].encoderFeatureSetting", 0)?;
            }
        } else {
            sdp.attr("x-nv-clientSupportHevc", 0)?;
            sdp.attr("x-nv-vqos[0].bitStreamFormat", 0)?;
        }
        if major >= 7 {
            let hdr_formats = match style {
                OfferStyle::Desktop => 0xaa00,
                OfferStyle::Android => 0x2200,
            };
            sdp.attr(
                "x-nv-video[0].dynamicRangeMode",
                u8::from(c.video_format & hdr_formats != 0),
            )?;
            sdp.attr(
                "x-nv-video[0].maxNumReferenceFrames",
                u8::from(!c.decoder_invalidation),
            )?;
            sdp.attr("x-nv-video[0].clientRefreshRateX100", c.refresh_rate)?;
        }
        sdp.attr("x-nv-audio.surround.numChannels", c.channels)?;
        sdp.attr("x-nv-audio.surround.channelMask", c.channel_mask)?;
        sdp.attr("x-nv-audio.surround.enable", u8::from(c.channels > 2))?;
    }
    if major >= 7 {
        let slow = c.audio_capabilities & SLOW_OPUS != 0;
        effects.high_quality_surround =
            c.bitrate >= 15_000 && c.channels > 2 && c.high_quality_surround && !slow;
        if !effects.high_quality_surround
            && (slow || (c.audio_capabilities & ARBITRARY_AUDIO_DURATION != 0 && c.bitrate < 5000))
        {
            effects.audio_duration = 10;
        }
        sdp.attr(
            "x-nv-audio.surround.AudioQuality",
            u8::from(effects.high_quality_surround),
        )?;
        sdp.attr("x-nv-aqos.packetDuration", effects.audio_duration)?;
        sdp.attr(
            "x-nv-video[0].encoderCscMode",
            (c.color_space << 1) | c.color_range,
        )?;
    }
    write!(
        sdp,
        "t=0 0\r\nm=video {}  \r\n",
        if major < 4 { 47996 } else { c.video_port }
    )?;
    Ok((sdp, effects))
}

pub fn desktop_offer(
    config: &Configuration,
    address: &str,
) -> io::Result<(Vec<u8>, Effects)> {
    build(config, address, OfferStyle::Desktop).map(|(sdp, effects)| (sdp.0, effects))
}

pub fn android_offer(
    config: &Configuration,
    address: &str,
) -> io::Result<(Vec<u8>, Effects)> {
    build(config, address, OfferStyle::Android).map(|(sdp, effects)| (sdp.0, effects))
}

/// The address is a native NUL-terminated numeric address. The allocator
/// returns writable memory owned by the caller. On failure, no effects commit.
#[no_mangle]
pub unsafe extern "C" fn pl_client_sdp_offer(
    config: &Configuration,
    address: *const c_char,
    length: &mut i32,
    output: *mut Effects,
    allocate: unsafe extern "C" fn(usize) -> *mut c_void,
) -> *mut c_char {
    offer(config, address, length, output, allocate, desktop_offer)
}

/// Android's Moonlight baseline does not advertise the desktop YUV 4:4:4
/// extension. Keep its ANNOUNCE wire format while sharing the SDP generator.
#[no_mangle]
pub unsafe extern "C" fn pl_android_sdp_offer(
    config: &Configuration,
    address: *const c_char,
    length: &mut i32,
    output: *mut Effects,
    allocate: unsafe extern "C" fn(usize) -> *mut c_void,
) -> *mut c_char {
    offer(
        config,
        address,
        length,
        output,
        allocate,
        |config, address| {
            build(config, address, OfferStyle::Android).map(|(sdp, effects)| (sdp.0, effects))
        },
    )
}

unsafe fn offer(
    config: &Configuration,
    address: *const c_char,
    length: &mut i32,
    output: *mut Effects,
    allocate: unsafe extern "C" fn(usize) -> *mut c_void,
    build: impl FnOnce(&Configuration, &str) -> io::Result<(Vec<u8>, Effects)>,
) -> *mut c_char {
    if address.is_null() || output.is_null() {
        return ptr::null_mut();
    }
    let Ok(address) = CStr::from_ptr(address).to_str() else {
        return ptr::null_mut();
    };
    let Ok((sdp, effects)) = build(config, address) else {
        return ptr::null_mut();
    };
    let data = allocate(sdp.len() + 1).cast::<u8>();
    if !data.is_null() {
        ptr::copy_nonoverlapping(sdp.as_ptr(), data, sdp.len());
        data.add(sdp.len()).write(0);
        *length = sdp.len() as i32;
        output.write(effects);
    }
    data.cast()
}
