use crate::colorspace::CodecColor;
use anyhow::{ensure, Context, Result};
use mini_nvcodec::{guids::*, nvenc_sys::*, NvencApiVersion};
use piulink_stream_rate::{Controller, RateChange};
use std::{ffi::c_void, ptr::null_mut};
use windows::core::Interface;
use windows::Win32::Graphics::{Direct3D11::ID3D11Texture2D, Dxgi::Common::*};
#[path = "cuda.rs"]
mod cuda;

const PRESETS: [(GUID, &str); 7] = [
    (NV_ENC_PRESET_P1_GUID, "P1"),
    (NV_ENC_PRESET_P2_GUID, "P2"),
    (NV_ENC_PRESET_P3_GUID, "P3"),
    (NV_ENC_PRESET_P4_GUID, "P4"),
    (NV_ENC_PRESET_P5_GUID, "P5"),
    (NV_ENC_PRESET_P6_GUID, "P6"),
    (NV_ENC_PRESET_P7_GUID, "P7"),
];

fn preset_guid(number: u32) -> GUID {
    PRESETS[(number.clamp(1, PRESETS.len() as u32) - 1) as usize].0
}

fn preset_name(guid: GUID) -> &'static str {
    PRESETS.iter().find_map(|&(value, name)| (guid == value).then_some(name)).unwrap_or("Unknown")
}

// These SDK structs contain only integer, nullable pointer and C-union fields.
// Reserved bytes must start at zero. Each call sets the SDK version explicitly.
fn check(status: NVENCSTATUS, action: &str) -> Result<()> {
    ensure!(
        status == NVENCSTATUS::SUCCESS,
        "{action}: NVENC status {}",
        status.0
    );
    Ok(())
}

pub struct Settings {
    pub codec: u32,
    pub width: u32,
    pub height: u32,
    pub numerator: u32,
    pub denominator: u32,
    pub kbps: u32,
    pub refs: u32,
    pub color: CodecColor,
    pub options: Tuning,
}

#[derive(Default)]
pub struct Tuning {
    preset: Option<u8>,
    multipass: Option<NV_ENC_MULTI_PASS>,
    split: Option<u32>,
}

impl Tuning {
    pub fn read(preset: Option<&str>, multipass: Option<&str>, split: Option<&str>) -> Self {
        Self {
            preset: preset.and_then(|number| number.parse().ok()).filter(|value| (1..=7).contains(value)),
            multipass: multipass.map(|value| match value {
                "disabled" => NV_ENC_MULTI_PASS::DISABLED,
                "full_res" => NV_ENC_MULTI_PASS::TWO_PASS_FULL_RESOLUTION,
                _ => NV_ENC_MULTI_PASS::TWO_PASS_QUARTER_RESOLUTION,
            }),
            split: split.map(|value| match value {
                "disabled" => NV_ENC_SPLIT_DISABLE_MODE,
                "enabled" => NV_ENC_SPLIT_AUTO_FORCED_MODE,
                _ => NV_ENC_SPLIT_AUTO_MODE,
            }),
        }
    }
}
pub struct Encoder {
    api: NV_ENCODE_API_FUNCTION_LIST,
    session: *mut c_void,
    registered: NV_ENC_REGISTERED_PTR,
    output: NV_ENC_OUTPUT_PTR,
    init: NV_ENC_INITIALIZE_PARAMS,
    config: NV_ENC_CONFIG,
    version: NvencApiVersion,
    controller: Controller,
    reference_buffer: u32,
    last_picture: u64,
    last_key: u64,
    invalidated: (u64, u64),
    cuda: Option<cuda::Surface>,
    _texture: ID3D11Texture2D,
}
impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe {
            if !self.registered.is_null() {
                (self.api.nvEncUnregisterResource.unwrap())(self.session, self.registered);
            }
            if !self.output.is_null() {
                (self.api.nvEncDestroyBitstreamBuffer.unwrap())(self.session, self.output);
            }
            (self.api.nvEncDestroyEncoder.unwrap())(self.session);
        }
    }
}

fn configure(
    config: &mut NV_ENC_CONFIG,
    settings: &Settings,
    refs: u32,
    ten_bit: bool,
    yuv444: bool,
) {
    let depth = if ten_bit {
        NV_ENC_BIT_DEPTH::DEPTH_10
    } else {
        NV_ENC_BIT_DEPTH::DEPTH_8
    };
    let color = &settings.color;
    let primaries = NV_ENC_VUI_COLOR_PRIMARIES(color.primaries.into());
    let transfer = NV_ENC_VUI_TRANSFER_CHARACTERISTIC(color.transfer.into());
    let matrix = NV_ENC_VUI_MATRIX_COEFFS(color.matrix.into());
    let full = u32::from(color.range == 2);
    let vui = |v: &mut NV_ENC_CONFIG_H264_VUI_PARAMETERS| {
        v.videoSignalTypePresentFlag = 1;
        v.videoFormat = NV_ENC_VUI_VIDEO_FORMAT::UNSPECIFIED;
        v.videoFullRangeFlag = full;
        v.colourDescriptionPresentFlag = 1;
        v.colourPrimaries = primaries;
        v.transferCharacteristics = transfer;
        v.colourMatrix = matrix;
        v.chromaSampleLocationFlag = u32::from(!yuv444);
        v.chromaSampleLocationTop = 0;
        v.chromaSampleLocationBot = 0;
        v.bitstreamRestrictionFlag = 1;
    };
    // The native stream sends IDRs at startup, on recovery, and during bitrate resets.
    // An unsolicited IDR can briefly lose detail even when the desktop is static.
    config.gopLength = NVENC_INFINITE_GOPLENGTH;
    config.frameIntervalP = 1;
    config.rcParams.rateControlMode = NV_ENC_PARAMS_RC_MODE::CBR;
    config.rcParams.averageBitRate = settings.kbps * 1000;
    config.rcParams.maxBitRate = config.rcParams.averageBitRate;
    // A single-frame budget starves IDRs at high refresh rates and makes fine text flash.
    // Allow up to three frame budgets, capping the extra headroom at 25 ms of bitrate.
    let bitrate = u64::from(config.rcParams.averageBitRate);
    let frames_per_second = u64::from(settings.numerator.div_ceil(settings.denominator));
    let frame_budget = bitrate / frames_per_second;
    let refresh_budget = (bitrate * 3 / frames_per_second).min(bitrate / 40);
    config.rcParams.vbvBufferSize = frame_budget.max(refresh_budget) as u32;
    config.rcParams.vbvInitialDelay = config.rcParams.vbvBufferSize;
    config.rcParams.set_zeroReorderDelay(1);
    if let Some(pass) = settings.options.multipass {
        config.rcParams.multiPass = pass;
    }
    unsafe {
        match settings.codec {
            0 => {
                config.profileGUID = if yuv444 {
                    NV_ENC_H264_PROFILE_HIGH_444_GUID
                } else {
                    NV_ENC_H264_PROFILE_HIGH_GUID
                };
                let h = &mut config.encodeCodecConfig.h264Config;
                if yuv444 {
                    h.chromaFormatIDC = 3;
                }
                h.idrPeriod = NVENC_INFINITE_GOPLENGTH;
                h.set_repeatSPSPPS(1);
                h.set_outputAUD(1);
                h.set_enableFillerDataInsertion(0);
                h.maxNumRefFrames = refs;
                h.numRefL0 = NV_ENC_NUM_REF_FRAMES(1);
                vui(&mut h.h264VUIParameters);
            }
            1 => {
                config.profileGUID = if yuv444 {
                    NV_ENC_HEVC_PROFILE_FREXT_GUID
                } else if ten_bit {
                    NV_ENC_HEVC_PROFILE_MAIN10_GUID
                } else {
                    NV_ENC_HEVC_PROFILE_MAIN_GUID
                };
                let h = &mut config.encodeCodecConfig.hevcConfig;
                h.inputBitDepth = depth;
                h.outputBitDepth = depth;
                if yuv444 {
                    h.set_chromaFormatIDC(3);
                }
                h.idrPeriod = NVENC_INFINITE_GOPLENGTH;
                h.set_repeatSPSPPS(1);
                h.set_outputAUD(1);
                h.set_enableFillerDataInsertion(0);
                h.maxNumRefFramesInDPB = refs;
                h.numRefL0 = NV_ENC_NUM_REF_FRAMES(1);
                vui(&mut h.hevcVUIParameters);
            }
            _ => {
                let a = &mut config.encodeCodecConfig.av1Config;
                a.inputBitDepth = depth;
                a.outputBitDepth = depth;
                if yuv444 {
                    a.set_chromaFormatIDC(3);
                }
                a.idrPeriod = NVENC_INFINITE_GOPLENGTH;
                a.set_repeatSeqHdr(1);
                a.set_enableBitstreamPadding(0);
                a.maxNumRefFramesInDPB = refs;
                a.numFwdRefs = NV_ENC_NUM_REF_FRAMES(1);
                a.colorPrimaries = primaries;
                a.transferCharacteristics = transfer;
                a.matrixCoefficients = matrix;
                a.colorRange = full;
            }
        }
    }
}

impl Encoder {
    pub fn open(texture: &ID3D11Texture2D, settings: &Settings) -> Result<Self> {
        let s = settings;
        let mut desc = Default::default();
        unsafe { texture.GetDesc(&mut desc) };
        let (format, ten_bit, yuv444) = match desc.Format {
            DXGI_FORMAT_NV12 => (NV_ENC_BUFFER_FORMAT::NV12, false, false),
            DXGI_FORMAT_P010 => (NV_ENC_BUFFER_FORMAT::YUV420_10BIT, true, false),
            DXGI_FORMAT_AYUV => (NV_ENC_BUFFER_FORMAT::AYUV, false, true),
            DXGI_FORMAT_R16_UINT => (NV_ENC_BUFFER_FORMAT::YUV444_10BIT, true, true),
            _ => anyhow::bail!("unsupported NVENC desktop surface"),
        };
        ensure!(!ten_bit || s.codec != 0, "10-bit AVC is unsupported");
        let stacked = ten_bit && yuv444;
        let rows = s
            .height
            .checked_mul(if stacked { 3 } else { 1 })
            .context("NVENC surface height overflow")?;
        ensure!(
            (desc.Width, desc.Height) == (s.width, rows),
            "NVENC surface size mismatch"
        );
        ensure!(
            s.codec <= 2
                && s.denominator > 0
                && s.numerator >= s.denominator
                && (100..=500_000).contains(&s.kbps),
            "invalid NVENC settings"
        );
        let driver = mini_nvcodec::require_nvenc().context("loading NVIDIA encoder driver")?;
        // Use the same SDK vintage as the modified Sunshine encoder.
        let version = NvencApiVersion::V13_0;
        ensure!(
            version.supported_by(driver.max_supported_version),
            "driver requires the compatibility encoder"
        );
        let api = driver
            .create_function_list(version)
            .map_err(|e| anyhow::anyhow!("opening NVENC function table: {e:?}"))?;
        let codec = [
            NV_ENC_CODEC_H264_GUID,
            NV_ENC_CODEC_HEVC_GUID,
            NV_ENC_CODEC_AV1_GUID,
        ][s.codec as usize];
        // Default to P2 (matches original PiuLink quality with minimal latency overhead) unless overridden.
        let preset = preset_guid(u32::from(settings.options.preset.unwrap_or(2)));
        let tuning = NV_ENC_TUNING_INFO::ULTRA_LOW_LATENCY;
        unsafe {
            let device = texture.GetDevice()?;
            let mut args: NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS = std::mem::zeroed();
            args.version = version.open_encode_session_ex_params_ver();
            args.apiVersion = version.nvencapi_version();
            let cuda = stacked
                .then(|| cuda::Surface::open(texture, s.width, s.height))
                .transpose()?;
            if let Some(cuda) = &cuda {
                args.deviceType = NV_ENC_DEVICE_TYPE::CUDA;
                args.device = cuda.context;
            } else {
                args.deviceType = NV_ENC_DEVICE_TYPE::DIRECTX;
                args.device = device.as_raw();
            }
            let mut session = null_mut();
            check(
                (api.nvEncOpenEncodeSessionEx
                    .context("missing session API")?)(&mut args, &mut session),
                "open D3D11 session",
            )?;
            let mut encoder = Self {
                api,
                session,
                registered: null_mut(),
                output: null_mut(),
                version,
                init: std::mem::zeroed(),
                config: std::mem::zeroed(),
                cuda,
                _texture: texture.clone(),
                controller: Controller::new(s.kbps, s.numerator.div_ceil(s.denominator)),
                reference_buffer: 0,
                last_picture: 0,
                last_key: 0,
                invalidated: (0, 0),
            };
            let api = &encoder.api;
            let mut p: NV_ENC_PRESET_CONFIG = std::mem::zeroed();
            p.version = version.preset_config_ver();
            p.presetCfg.version = version.config_ver();
            check(
                (api.nvEncGetEncodePresetConfigEx.unwrap())(session, codec, preset, tuning, &mut p),
                "read low-latency preset",
            )?;
            encoder.config = p.presetCfg;
            let capability = |cap| {
                let mut query: NV_ENC_CAPS_PARAM = std::mem::zeroed();
                query.version = version.caps_param_ver();
                query.capsToQuery = cap;
                let mut value = 0;
                match api.nvEncGetEncodeCaps {
                    Some(get)
                        if get(session, codec, &mut query, &mut value) == NVENCSTATUS::SUCCESS =>
                    {
                        value
                    }
                    _ => 0,
                }
            };
            let supported = |cap| capability(cap) != 0;
            let refs = if !supported(NV_ENC_CAPS::SUPPORT_MULTIPLE_REF_FRAMES) {
                1
            } else if s.refs != 0 {
                s.refs
            } else if s.codec == 2 {
                8
            } else {
                5
            };
            if supported(NV_ENC_CAPS::SUPPORT_REF_PIC_INVALIDATION)
                && api.nvEncInvalidateRefFrames.is_some()
            {
                encoder.reference_buffer = refs;
            }
            ensure!(
                !ten_bit || supported(NV_ENC_CAPS::SUPPORT_10BIT_ENCODE),
                "NVENC 10-bit encoding unsupported"
            );
            ensure!(
                !yuv444 || supported(NV_ENC_CAPS::SUPPORT_YUV444_ENCODE),
                "NVENC 4:4:4 encoding unsupported"
            );
            configure(&mut encoder.config, s, refs, ten_bit, yuv444);
            let init = &mut encoder.init;
            init.version = version.initialize_params_ver();
            init.encodeGUID = codec;
            init.presetGUID = preset;
            init.encodeWidth = s.width;
            init.encodeHeight = s.height;
            init.darWidth = s.width;
            init.darHeight = s.height;
            init.frameRateNum = s.numerator;
            init.frameRateDen = s.denominator;
            init.enablePTD = 1;
            init.tuningInfo = tuning;
            if let Some(split) = split_mode(s.codec, capability, s.options.split) {
                init.set_splitEncodeMode(split);
            }
            init.encodeConfig = &mut encoder.config;
            let result = (api.nvEncInitializeEncoder.unwrap())(session, init);
            // Never retain a self-reference when the Rust value moves.
            init.encodeConfig = null_mut();
            check(result, "initialize encoder")?;
            let mut reg: NV_ENC_REGISTER_RESOURCE = std::mem::zeroed();
            reg.version = version.register_resource_ver();
            reg.width = s.width;
            reg.height = s.height;
            if let Some(cuda) = &encoder.cuda {
                reg.resourceType = NV_ENC_INPUT_RESOURCE_TYPE::CUDADEVICEPTR;
                reg.resourceToRegister = cuda.address as usize as *mut c_void;
                reg.pitch = cuda.pitch.try_into()?;
            } else {
                reg.resourceType = NV_ENC_INPUT_RESOURCE_TYPE::DIRECTX;
                reg.resourceToRegister = texture.as_raw();
            }
            reg.bufferFormat = format;
            check(
                (api.nvEncRegisterResource.unwrap())(session, &mut reg),
                "register encoder texture",
            )?;
            encoder.registered = reg.registeredResource;
            let mut buffer: NV_ENC_CREATE_BITSTREAM_BUFFER = std::mem::zeroed();
            buffer.version = version.create_bitstream_buffer_ver();
            check(
                (api.nvEncCreateBitstreamBuffer.unwrap())(session, &mut buffer),
                "create output buffer",
            )?;
            encoder.output = buffer.bitstreamBuffer;
            eprintln!("NVENC: created encoder preset {}", preset_name(encoder.init.presetGUID));
            Ok(encoder)
        }
    }

    pub fn set_rate(&mut self, change: RateChange) -> bool {
        let rc = self.config.rcParams;
        self.controller.change_rate(
            change,
            rc.averageBitRate,
            rc.vbvBufferSize,
            true,
            |bps, vbv| unsafe {
                let mut next = self.config;
                next.rcParams.averageBitRate = bps;
                next.rcParams.maxBitRate = bps;
                next.rcParams.vbvBufferSize = vbv;
                let mut args: NV_ENC_RECONFIGURE_PARAMS = std::mem::zeroed();
                args.version = self.version.reconfigure_params_ver();
                args.reInitEncodeParams = self.init;
                args.reInitEncodeParams.encodeConfig = &mut next;
                args.set_resetEncoder(1);
                args.set_forceIDR(1);
                let status = (self.api.nvEncReconfigureEncoder.unwrap())(self.session, &mut args);
                if status != NVENCSTATUS::SUCCESS {
                    eprintln!("NVENC reconfigure declined: {}", status.0);
                    return false;
                }
                self.config = next;
                true
            },
        )
    }

    pub fn target_kbps(&self) -> u32 {
        self.config.rcParams.averageBitRate / 1000
    }

    pub fn can_force_idr(&self, frame: u64, minimum_gap: u64) -> bool {
        self.last_key == 0 || frame.saturating_sub(self.last_key) >= minimum_gap
    }

    pub fn supports_invalidation(&self) -> bool {
        self.reference_buffer > 1
    }

    pub fn invalidate(&mut self, first: u64, last: u64) -> Option<bool> {
        // Only timestamps from this encoder's current reference chain are valid.
        if !self.supports_invalidation() || first <= self.last_key || last > self.last_picture {
            return None;
        }
        let submit = self.api.nvEncInvalidateRefFrames?;
        piulink_stream_rate::invalidate_references(
            first,
            last,
            self.last_picture,
            self.reference_buffer,
            &mut self.invalidated,
            |timestamp| unsafe { submit(self.session, timestamp) == NVENCSTATUS::SUCCESS },
        )
    }

    pub fn observe(&mut self, bytes: usize, qp: u32, idr: bool) -> Option<u32> {
        let target = self.controller.observe(bytes as u64, qp, idr)?;
        self.set_rate(RateChange::Adaptive(target))
            .then(|| self.target_kbps())
    }

    pub fn encode(&mut self, frame: u64, idr: bool) -> Result<(Vec<u8>, bool, u32)> {
        if let Some(cuda) = &mut self.cuda {
            cuda.synchronize()?;
        }
        unsafe {
            let api = &self.api;
            let mut mapped: NV_ENC_MAP_INPUT_RESOURCE = std::mem::zeroed();
            mapped.version = self.version.map_input_resource_ver();
            mapped.registeredResource = self.registered;
            check(
                (api.nvEncMapInputResource.unwrap())(self.session, &mut mapped),
                "map encoder texture",
            )?;
            let mut pic: NV_ENC_PIC_PARAMS = std::mem::zeroed();
            pic.version = self.version.pic_params_ver();
            pic.inputWidth = self.init.encodeWidth;
            pic.inputHeight = self.init.encodeHeight;
            pic.inputBuffer = mapped.mappedResource;
            pic.outputBitstream = self.output;
            pic.bufferFmt = mapped.mappedBufferFmt;
            pic.pictureStruct = NV_ENC_PIC_STRUCT::FRAME;
            pic.inputTimeStamp = frame;
            pic.frameIdx = frame as u32;
            if idr {
                pic.encodePicFlags = NV_ENC_PIC_FLAG_FORCEIDR | NV_ENC_PIC_FLAG_OUTPUT_SPSPPS;
            }
            let result: Result<_> = (|| {
                check(
                    (api.nvEncEncodePicture.unwrap())(self.session, &mut pic),
                    "encode frame",
                )?;
                let mut lock: NV_ENC_LOCK_BITSTREAM = std::mem::zeroed();
                lock.version = self.version.lock_bitstream_ver();
                lock.outputBitstream = self.output;
                check(
                    (api.nvEncLockBitstream.unwrap())(self.session, &mut lock),
                    "read encoded frame",
                )?;
                let data = if lock.bitstreamBufferPtr.is_null() || lock.bitstreamSizeInBytes == 0 {
                    None
                } else {
                    Some(
                        std::slice::from_raw_parts(
                            lock.bitstreamBufferPtr.cast::<u8>(),
                            lock.bitstreamSizeInBytes as usize,
                        )
                        .to_vec(),
                    )
                };
                check(
                    (api.nvEncUnlockBitstream.unwrap())(self.session, self.output),
                    "release output buffer",
                )?;
                Ok((
                    data.context("empty encoded frame")?,
                    lock.pictureType == NV_ENC_PIC_TYPE::IDR,
                    lock.frameAvgQP,
                ))
            })();
            let unmapped =
                (api.nvEncUnmapInputResource.unwrap())(self.session, mapped.mappedResource);
            let encoded = result?;
            check(unmapped, "unmap encoder texture")?;
            self.last_picture = frame;
            if encoded.1 {
                self.last_key = frame;
                self.invalidated = (0, 0);
            }
            Ok(encoded)
        }
    }
}

fn split_mode(
    codec: u32,
    capability: impl FnOnce(NV_ENC_CAPS) -> i32,
    split: Option<u32>,
) -> Option<u32> {
    if codec == 0 || capability(NV_ENC_CAPS::NUM_ENCODER_ENGINES) <= 1 {
        return None;
    }
    Some(split.unwrap_or(NV_ENC_SPLIT_AUTO_MODE))
}

#[cfg(test)]
mod tuning_tests {
    use super::*;

    #[test]
    fn streaming_codecs_leave_idrs_to_startup_and_recovery() {
        for codec in 0..=2 {
            let settings = Settings {
                codec,
                width: 1920,
                height: 1080,
                numerator: 120,
                denominator: 1,
                kbps: 10_500,
                refs: 5,
                color: CodecColor {
                    primaries: 1,
                    transfer: 1,
                    matrix: 1,
                    range: 1,
                    swscale: 0,
                },
                options: Tuning::default(),
            };
            let mut config: NV_ENC_CONFIG = unsafe { std::mem::zeroed() };
            configure(&mut config, &settings, settings.refs, false, false);
            assert_eq!(config.gopLength, NVENC_INFINITE_GOPLENGTH);
            assert_eq!(config.frameIntervalP, 1);
            let idr_period = unsafe {
                match codec {
                    0 => config.encodeCodecConfig.h264Config.idrPeriod,
                    1 => config.encodeCodecConfig.hevcConfig.idrPeriod,
                    2 => config.encodeCodecConfig.av1Config.idrPeriod,
                    _ => unreachable!(),
                }
            };
            assert_eq!(idr_period, NVENC_INFINITE_GOPLENGTH);
        }
    }

    #[test]
    fn legacy_nvenc_tuning_maps_to_sdk_values_and_respects_encoder_count() {
        for (name, code) in [
            ("disabled", NV_ENC_MULTI_PASS::DISABLED),
            (
                "quarter_res",
                NV_ENC_MULTI_PASS::TWO_PASS_QUARTER_RESOLUTION,
            ),
            ("full_res", NV_ENC_MULTI_PASS::TWO_PASS_FULL_RESOLUTION),
        ] {
            assert_eq!(Tuning::read(None, Some(name), None).multipass, Some(code));
        }
        let split = Tuning::read(None, None, Some("enabled")).split;
        assert_eq!(
            split_mode(0, |_| panic!("AVC has no split capability"), split),
            None
        );
        assert_eq!(split_mode(1, |_| 1, split), None);
        assert_eq!(
            split_mode(
                2,
                |cap| {
                    assert_eq!(cap, NV_ENC_CAPS::NUM_ENCODER_ENGINES);
                    2
                },
                split
            ),
            Some(NV_ENC_SPLIT_AUTO_FORCED_MODE),
        );
    }
}
