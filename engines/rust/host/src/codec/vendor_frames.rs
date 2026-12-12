use crate::encoder_policy::Backend;
use std::process::Command;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum VendorFrames {
    Amf,
    Qsv,
}

impl VendorFrames {
    pub(crate) fn for_backend(backend: Backend) -> Option<Self> {
        match backend {
            Backend::AmdVce => Some(Self::Amf),
            Backend::QuickSync => Some(Self::Qsv),
            _ => None,
        }
    }

    pub(super) fn vendor(self) -> u32 {
        match self {
            Self::Amf => 0x1002,
            Self::Qsv => 0x8086,
        }
    }

    pub(crate) fn device(self, command: &mut Command) {
        command.args([
            "-init_hw_device",
            &format!("d3d11va=piulink_d3d:,vendor_id={:#06x}", self.vendor()),
        ]);
        let device = match self {
            Self::Amf => "piulink_d3d",
            Self::Qsv => {
                command.args(["-init_hw_device", "qsv=piulink_qsv@piulink_d3d"]);
                "piulink_qsv"
            }
        };
        command.args(["-filter_hw_device", device]);
    }

    pub(crate) fn upload(self, command: &mut Command) {
        let pixel_format = match self {
            Self::Amf => "+d3d11",
            Self::Qsv => "+qsv",
        };
        // A strict format makes an unsupported upload fail before selection,
        // so the caller can try the ordinary CPU-frame input.
        command.args(["-vf", "hwupload", "-pix_fmt", pixel_format]);
    }
}
