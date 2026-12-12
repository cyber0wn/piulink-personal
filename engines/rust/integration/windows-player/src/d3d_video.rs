use crate::decode::{Aperture, Codec, PixelFormat};
use std::{ptr, slice};
use windows::{
    core::{Error, Interface, Result},
    Win32::{
        Foundation::{E_UNEXPECTED, HMODULE},
        Graphics::{Direct3D::D3D_DRIVER_TYPE_HARDWARE, Direct3D11::*},
        Media::MediaFoundation::{
            IMFDXGIBuffer, IMFDXGIDeviceManager, IMFTransform, MFCreateDXGIDeviceManager,
            D3D12_VIDEO_DECODE_PROFILE_HEVC_MAIN10_444, D3D12_VIDEO_DECODE_PROFILE_HEVC_MAIN_444,
            MFT_MESSAGE_SET_D3D_MANAGER, MF_E_UNSUPPORTED_D3D_TYPE, MF_SA_D3D11_AWARE,
        },
    },
};

pub(crate) struct D3dVideo {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    _manager: IMFDXGIDeviceManager,
    readback: Option<Readback>,
    pixel: PixelFormat,
}

struct Readback {
    texture: ID3D11Texture2D,
    width: u32,
    height: u32,
}

pub(crate) unsafe fn hardware_device(
    flags: D3D11_CREATE_DEVICE_FLAG,
) -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    let mut device = None;
    let mut context = None;
    D3D11CreateDevice(
        None::<&windows::Win32::Graphics::Dxgi::IDXGIAdapter>,
        D3D_DRIVER_TYPE_HARDWARE,
        HMODULE::default(),
        D3D11_CREATE_DEVICE_VIDEO_SUPPORT | flags,
        None,
        D3D11_SDK_VERSION,
        Some(&mut device),
        None,
        Some(&mut context),
    )?;
    let device = device.ok_or_else(|| Error::from(E_UNEXPECTED))?;
    let context = context.ok_or_else(|| Error::from(E_UNEXPECTED))?;
    let _ = context
        .cast::<ID3D11Multithread>()?
        .SetMultithreadProtected(true);
    Ok((device, context))
}

impl D3dVideo {
    pub(crate) unsafe fn attach(
        transform: &IMFTransform,
        codec: Codec,
        pixel: PixelFormat,
        width: u32,
        height: u32,
    ) -> Result<Self> {
        let attributes = transform.GetAttributes()?;
        if attributes.GetUINT32(&MF_SA_D3D11_AWARE).unwrap_or_default() == 0 {
            return Err(Error::new(
                MF_E_UNSUPPORTED_D3D_TYPE,
                "Media Foundation decoder does not advertise D3D11 support",
            ));
        }

        let (device, context) = hardware_device(D3D11_CREATE_DEVICE_FLAG(0))?;
        let video = device.cast::<ID3D11VideoDevice>()?;
        let supported_profiles = match (codec, pixel) {
            (Codec::H264, PixelFormat::Nv12) => &[
                D3D11_DECODER_PROFILE_H264_VLD_NOFGT,
                D3D11_DECODER_PROFILE_H264_VLD_FGT,
            ][..],
            (Codec::Hevc, PixelFormat::Nv12) => &[D3D11_DECODER_PROFILE_HEVC_VLD_MAIN][..],
            (Codec::Hevc, PixelFormat::P010) => &[D3D11_DECODER_PROFILE_HEVC_VLD_MAIN10][..],
            (Codec::Hevc, PixelFormat::Ayuv) => &[D3D12_VIDEO_DECODE_PROFILE_HEVC_MAIN_444][..],
            (Codec::Hevc, PixelFormat::Y410) => &[D3D12_VIDEO_DECODE_PROFILE_HEVC_MAIN10_444][..],
            (Codec::Av1, PixelFormat::Ayuv | PixelFormat::Y410) => {
                &[D3D11_DECODER_PROFILE_AV1_VLD_PROFILE1][..]
            }
            (Codec::Av1, PixelFormat::Nv12 | PixelFormat::P010) => {
                &[D3D11_DECODER_PROFILE_AV1_VLD_PROFILE0][..]
            }
            (Codec::H264, _) => &[],
        };
        let format = pixel.dxgi();
        let supported = (0..video.GetVideoDecoderProfileCount()).any(|index| {
            let Ok(profile) = video.GetVideoDecoderProfile(index) else {
                return false;
            };
            supported_profiles.contains(&profile)
                && video
                    .CheckVideoDecoderFormat(&profile, format)
                    .is_ok_and(|supported| supported.as_bool())
                && video
                    .GetVideoDecoderConfigCount(&D3D11_VIDEO_DECODER_DESC {
                        Guid: profile,
                        SampleWidth: width,
                        SampleHeight: height,
                        OutputFormat: format,
                    })
                    .is_ok_and(|count| count > 0)
        });
        if !supported {
            return Err(Error::new(
                MF_E_UNSUPPORTED_D3D_TYPE,
                "Active graphics adapter has no compatible D3D11 decoder profile",
            ));
        }

        let mut token = 0;
        let mut manager = None;
        MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
        let manager = manager.ok_or_else(|| Error::from(E_UNEXPECTED))?;
        manager.ResetDevice(&device, token)?;
        transform.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)?;
        Ok(Self {
            device,
            context,
            _manager: manager,
            readback: None,
            pixel,
        })
    }

    pub(crate) unsafe fn read_frame(
        &mut self,
        buffer: &IMFDXGIBuffer,
        aperture: Aperture,
    ) -> Result<Vec<u8>> {
        let mut raw = ptr::null_mut();
        buffer.GetResource(&ID3D11Texture2D::IID, &mut raw)?;
        if raw.is_null() {
            return Err(Error::from(E_UNEXPECTED));
        }
        let texture = ID3D11Texture2D::from_raw(raw);
        let index = buffer.GetSubresourceIndex()?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        texture.GetDesc(&mut desc);
        if desc.Format != self.pixel.dxgi()
            || !aperture.fits(desc.Width, desc.Height)
            || desc.MipLevels != 1
            || index >= desc.ArraySize
            || desc.SampleDesc.Count != 1
        {
            return Err(Error::from(MF_E_UNSUPPORTED_D3D_TYPE));
        }

        if self
            .readback
            .as_ref()
            .is_none_or(|cached| cached.width != desc.Width || cached.height != desc.Height)
        {
            let mut texture = None;
            let staging = D3D11_TEXTURE2D_DESC {
                Usage: D3D11_USAGE_STAGING,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                ArraySize: 1,
                BindFlags: 0,
                MiscFlags: 0,
                ..desc
            };
            self.device
                .CreateTexture2D(&staging, None, Some(&mut texture))?;
            self.readback = Some(Readback {
                texture: texture.ok_or_else(|| Error::from(E_UNEXPECTED))?,
                width: desc.Width,
                height: desc.Height,
            });
        }
        let staging = &self
            .readback
            .as_ref()
            .ok_or_else(|| Error::from(E_UNEXPECTED))?
            .texture;
        self.context
            .CopySubresourceRegion(staging, 0, 0, 0, 0, &texture, index, None);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        self.context
            .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
        let bytes_per_sample = self.pixel.bytes_per_sample();
        let result = if mapped.pData.is_null() || mapped.RowPitch < desc.Width * bytes_per_sample {
            Err(Error::from(E_UNEXPECTED))
        } else {
            let pitch = mapped.RowPitch as usize;
            let data = slice::from_raw_parts(
                mapped.pData.cast::<u8>(),
                pitch * self.pixel.rows(desc.Height) as usize,
            );
            Ok(self.pixel.copy_pixels(aperture, data, pitch, desc.Height))
        };
        self.context.Unmap(staging, 0);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nv12_readback_skips_surface_row_padding_and_uses_the_allocated_chroma_offset() {
        let surface: Vec<u8> = (0..72).collect();
        let visible_area = Aperture {
            x: 2,
            y: 2,
            width: 4,
            height: 2,
        };
        assert_eq!(
            visible_area.copy_420(&surface, 8, 6, 1),
            [18, 19, 20, 21, 26, 27, 28, 29, 58, 59, 60, 61]
        );
    }
}
