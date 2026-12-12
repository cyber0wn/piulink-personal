/// Encoder probe results used by GameStream discovery and RTSP DESCRIBE.
/// Sunshine mode 1 disables a codec, mode 2 enables 8-bit, and mode 3 adds 10-bit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CodecSupport {
    pub hevc: i32,
    pub av1: i32,
    pub yuv444: [bool; 3],
    pub yuv444_10: [bool; 3],
    pub invalidate: bool,
}

impl CodecSupport {
    pub const AVC_ONLY: Self = Self {
        hevc: 1,
        av1: 1,
        yuv444: [false; 3],
        yuv444_10: [false; 3],
        invalidate: false,
    };

    pub fn flags(&self) -> u32 {
        let mut mask = 1;
        if self.yuv444[0] {
            mask |= 0x40000;
        }
        if self.hevc >= 2 {
            mask |= 0x100;
            if self.yuv444[1] {
                mask |= 0x80000;
            }
        }
        if self.hevc >= 3 {
            mask |= 0x200;
            if self.yuv444_10[1] {
                mask |= 0x100000;
            }
        }
        if self.av1 >= 2 {
            mask |= 0x10000;
            if self.yuv444[2] {
                mask |= 0x200000;
            }
        }
        if self.av1 >= 3 {
            mask |= 0x20000;
            if self.yuv444_10[2] {
                mask |= 0x400000;
            }
        }
        mask
    }

    pub fn max_hevc_luma(&self) -> u32 {
        if self.hevc > 1 {
            1869449984
        } else {
            0
        }
    }

    pub fn describe(&self, sdp: &mut String) {
        if self.invalidate {
            sdp.push_str("a=x-nv-video[0].refPicInvalidation:1\n");
        }
        if self.hevc != 1 {
            sdp.push_str("sprop-parameter-sets=AAAAAU\n");
        }
        if self.av1 != 1 {
            sdp.push_str("a=rtpmap:98 AV1/90000\n");
        }
    }
}
