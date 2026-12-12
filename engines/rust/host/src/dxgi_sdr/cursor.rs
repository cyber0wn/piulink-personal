use super::gpu::{bytecode, compile, texture};
use anyhow::{ensure, Context, Result};
use windows::{
    core::s,
    Win32::Graphics::{
        Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST,
        Direct3D11::*,
        Dxgi::{Common::*, DXGI_OUTDUPL_POINTER_SHAPE_INFO},
    },
};

pub struct Shape {
    pub width: u32,
    pub height: u32,
    pub alpha: Vec<u32>,
    pub invert: Vec<u32>,
}

impl Shape {
    pub fn decode(data: &[u8], desc: &DXGI_OUTDUPL_POINTER_SHAPE_INFO) -> Result<Self> {
        const BLACK: u32 = 0xff000000;
        const WHITE: u32 = 0xffffffff;
        let [width, rows, stride] = [desc.Width, desc.Height, desc.Pitch].map(|x| x as usize);
        let mono = desc.Type == 1;
        ensure!(
            matches!(desc.Type, 1 | 2 | 4)
                && width > 0
                && width <= 2048
                && rows > 0
                && rows <= 4096
                && (!mono || rows % 2 == 0),
            "invalid DXGI pointer shape"
        );
        let row_bytes = if mono { width.div_ceil(8) } else { width * 4 };
        ensure!(
            stride >= row_bytes
                && stride
                    .checked_mul(rows)
                    .is_some_and(|bytes| bytes <= data.len()),
            "truncated DXGI pointer pixels"
        );
        let height = if mono { rows / 2 } else { rows };
        let mut alpha = Vec::with_capacity(width * height);
        let mut invert = Vec::new();
        for y in 0..height {
            for x in 0..width {
                if mono {
                    let i = y * stride + x / 8;
                    let bit = 1 << (7 - (x % 8));
                    let and = data[i] & bit != 0;
                    let xor = data[i + height * stride] & bit != 0;
                    alpha.push(match (and, xor) {
                        (false, false) => BLACK,
                        (false, true) => WHITE,
                        (true, _) => 0,
                    });
                    invert.push(if and && xor { WHITE } else { 0 });
                } else {
                    let offset = y * stride + 4 * x;
                    let pixel = u32::from_le_bytes(data[offset..offset + 4].try_into()?);
                    if desc.Type == 2 {
                        alpha.push(pixel);
                    } else {
                        match pixel >> 24 {
                            0 => {
                                alpha.push(pixel | BLACK);
                                invert.push(0);
                            }
                            255 => {
                                alpha.push(0);
                                invert.push(pixel);
                            }
                            _ => anyhow::bail!("invalid DXGI masked-color pointer alpha"),
                        }
                    }
                }
            }
        }
        Ok(Self {
            width: desc.Width,
            height: height as u32,
            alpha,
            invert,
        })
    }
}

pub fn viewport(rotation: u32, [x, y]: [i32; 2], [w, h]: [i32; 2], [pw, ph]: [i32; 2]) -> [i32; 4] {
    match rotation {
        1 => [y, w - pw - x, ph, pw],
        2 => [w - pw - x, h - ph - y, pw, ph],
        3 => [h - ph - y, x, ph, pw],
        _ => [x, y, pw, ph],
    }
}

struct Images {
    size: [i32; 2],
    alpha: Option<ID3D11ShaderResourceView>,
    invert: Option<ID3D11ShaderResourceView>,
}

pub struct Cursor {
    rotation: u32,
    vertex: ID3D11VertexShader,
    pixel: ID3D11PixelShader,
    constants: ID3D11Buffer,
    sampler: ID3D11SamplerState,
    alpha: ID3D11BlendState,
    invert: ID3D11BlendState,
    images: Option<Images>,
    surface: Option<(ID3D11Texture2D, ID3D11RenderTargetView)>,
}

impl Cursor {
    pub fn new(device: &ID3D11Device, rotation: u32, hdr: bool) -> Result<Self> {
        let mut vertex = None;
        let mut pixel = None;
        let mut constants = None;
        let mut sampler = None;
        let scale = if hdr { 300f32 / 80. } else { 1. };
        let data = [rotation, scale.to_bits(), 0, 0];
        unsafe {
            device.CreateVertexShader(
                bytecode(&compile(s!("pointer_vs"), s!("vs_5_0"))?),
                None,
                Some(&mut vertex),
            )?;
            device.CreatePixelShader(
                bytecode(&compile(s!("pointer_ps"), s!("ps_5_0"))?),
                None,
                Some(&mut pixel),
            )?;
            device.CreateBuffer(
                &D3D11_BUFFER_DESC {
                    ByteWidth: 16,
                    Usage: D3D11_USAGE_IMMUTABLE,
                    BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                    ..Default::default()
                },
                Some(&D3D11_SUBRESOURCE_DATA {
                    pSysMem: data.as_ptr().cast(),
                    ..Default::default()
                }),
                Some(&mut constants),
            )?;
            device.CreateSamplerState(
                &D3D11_SAMPLER_DESC {
                    Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                    AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                    AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                    AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                    ComparisonFunc: D3D11_COMPARISON_NEVER,
                    MaxLOD: f32::MAX,
                    ..Default::default()
                },
                Some(&mut sampler),
            )?;
        }
        Ok(Self {
            rotation,
            vertex: vertex.context("missing cursor vertex shader")?,
            pixel: pixel.context("missing cursor pixel shader")?,
            constants: constants.context("missing cursor rotation constants")?,
            sampler: sampler.context("missing cursor sampler")?,
            alpha: blend(device, D3D11_BLEND_SRC_ALPHA, D3D11_BLEND_INV_SRC_ALPHA, 15)?,
            invert: blend(
                device,
                D3D11_BLEND_INV_DEST_COLOR,
                D3D11_BLEND_INV_SRC_COLOR,
                7,
            )?,
            images: None,
            surface: None,
        })
    }

    pub fn set_shape(&mut self, device: &ID3D11Device, shape: Shape) -> Result<()> {
        let upload = |pixels: &[u32]| -> Result<Option<ID3D11ShaderResourceView>> {
            if !pixels.iter().any(|&pixel| pixel != 0) {
                return Ok(None);
            }
            let mut texture = None;
            let mut view = None;
            unsafe {
                device.CreateTexture2D(
                    &D3D11_TEXTURE2D_DESC {
                        Width: shape.width,
                        Height: shape.height,
                        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        Usage: D3D11_USAGE_IMMUTABLE,
                        ArraySize: 1,
                        MipLevels: 1,
                        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                        SampleDesc: DXGI_SAMPLE_DESC {
                            Count: 1,
                            Quality: 0,
                        },
                        ..Default::default()
                    },
                    Some(&D3D11_SUBRESOURCE_DATA {
                        pSysMem: pixels.as_ptr().cast(),
                        SysMemPitch: shape.width * 4,
                        ..Default::default()
                    }),
                    Some(&mut texture),
                )?;
                device.CreateShaderResourceView(
                    &texture.context("missing cursor texture")?,
                    None,
                    Some(&mut view),
                )?;
            }
            Ok(view)
        };
        self.images = Some(Images {
            size: [shape.width as i32, shape.height as i32],
            alpha: upload(&shape.alpha)?,
            invert: upload(&shape.invert)?,
        });
        Ok(())
    }

    pub fn composite(
        &mut self,
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        desktop: &ID3D11Texture2D,
        position: [i32; 2],
        (width, height): (u32, u32),
        format: DXGI_FORMAT,
    ) -> Result<ID3D11Texture2D> {
        let Some(images) = &self.images else {
            return Ok(desktop.clone());
        };
        let size = if self.rotation & 1 == 0 {
            [width as i32, height as i32]
        } else {
            [height as i32, width as i32]
        };
        let [x, y, w, h] = viewport(self.rotation, position, size, images.size);
        if x >= width as i32
            || y >= height as i32
            || x + w <= 0
            || y + h <= 0
            || (images.alpha.is_none() && images.invert.is_none())
        {
            return Ok(desktop.clone());
        }
        let (surface, target) = match &self.surface {
            Some(existing) => existing,
            None => {
                let surface = texture(
                    device,
                    &D3D11_TEXTURE2D_DESC {
                        Width: width,
                        Height: height,
                        ArraySize: 1,
                        MipLevels: 1,
                        Format: format,
                        SampleDesc: DXGI_SAMPLE_DESC {
                            Count: 1,
                            Quality: 0,
                        },
                        BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                        ..Default::default()
                    },
                )?;
                let mut view = None;
                unsafe { device.CreateRenderTargetView(&surface, None, Some(&mut view))? };
                self.surface
                    .insert((surface, view.context("missing pointer render target")?))
            }
        };
        unsafe {
            ctx.CopyResource(surface, desktop);
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.VSSetShader(&self.vertex, None);
            ctx.VSSetConstantBuffers(1, Some(&[Some(self.constants.clone())]));
            ctx.PSSetShader(&self.pixel, None);
            ctx.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            ctx.PSSetConstantBuffers(1, Some(&[Some(self.constants.clone())]));
            ctx.OMSetRenderTargets(Some(&[Some(target.clone())]), None);
            ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                TopLeftX: x as f32,
                TopLeftY: y as f32,
                Width: w as f32,
                Height: h as f32,
                MinDepth: 0.,
                MaxDepth: 1.,
            }]));
            for (view, blend) in [(&images.alpha, &self.alpha), (&images.invert, &self.invert)] {
                if let Some(view) = view {
                    ctx.OMSetBlendState(blend, None, u32::MAX);
                    ctx.PSSetShaderResources(1, Some(&[Some(view.clone())]));
                    ctx.Draw(3, 0);
                }
            }
            ctx.ClearState();
        }
        Ok(surface.clone())
    }
}

fn blend(
    device: &ID3D11Device,
    src: D3D11_BLEND,
    dst: D3D11_BLEND,
    mask: u8,
) -> Result<ID3D11BlendState> {
    let mut desc = D3D11_BLEND_DESC::default();
    desc.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
        BlendEnable: true.into(),
        SrcBlend: src,
        DestBlend: dst,
        BlendOp: D3D11_BLEND_OP_ADD,
        SrcBlendAlpha: D3D11_BLEND_ZERO,
        DestBlendAlpha: D3D11_BLEND_ZERO,
        BlendOpAlpha: D3D11_BLEND_OP_ADD,
        RenderTargetWriteMask: mask,
    };
    let mut state = None;
    unsafe { device.CreateBlendState(&desc, Some(&mut state))? };
    state.context("missing cursor blend state")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monochrome_padding_does_not_shift_the_next_row() {
        let desc = DXGI_OUTDUPL_POINTER_SHAPE_INFO {
            Type: 1,
            Width: 9,
            Height: 4,
            Pitch: 3,
            ..Default::default()
        };
        let data = [
            0x50, 0x80, 0xff, 0xa0, 0x00, 0xff, // AND rows
            0x30, 0x80, 0xff, 0x20, 0x80, 0xff, // XOR rows
        ];
        let shape = Shape::decode(&data, &desc).unwrap();
        assert_eq!((shape.width, shape.height), (9, 2));
        assert_eq!(shape.alpha[..4], [0xff000000, 0, 0xffffffff, 0]);
        assert_eq!(shape.invert[3], 0xffffffff);
        assert_eq!(shape.invert[8], 0xffffffff);
        assert_eq!(shape.alpha[9..12], [0, 0xff000000, 0]);
        assert_eq!(shape.invert[11], 0xffffffff);
        assert_eq!(shape.alpha[17], 0xffffffff);
        assert!(Shape::decode(&data[..11], &desc).is_err());
    }

    #[test]
    fn masked_color_rejects_invalid_alpha_values() {
        let desc = DXGI_OUTDUPL_POINTER_SHAPE_INFO {
            Type: 4,
            Width: 1,
            Height: 1,
            Pitch: 4,
            ..Default::default()
        };
        assert!(Shape::decode(&[0, 0, 0, 0x80], &desc).is_err());
    }
}
