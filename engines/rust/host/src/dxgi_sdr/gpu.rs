#[path = "image_rows.rs"]
mod image_rows;
use image_rows::ImageRows;
use crate::colorspace::Colorspace;
use anyhow::{ensure, Context, Result};
use std::io::Write;
use windows::core::{s, PCSTR};
use windows::Win32::Graphics::{
    Direct3D::{Fxc::D3DCompile, ID3DBlob, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST},
    Direct3D11::*,
    Dxgi::Common::*,
};

#[repr(C)]
struct Constants {
    colors: [f32; 16],
    offset: [f32; 2],
    rotation: u32,
    white: f32,
    pq: u32,
    ten_bit: u32,
    plane_height: u32,
    pixel_shift: u32,
    fit: [f32; 4],
}

pub fn surface_format(ten_bit: bool, yuv444: bool) -> (DXGI_FORMAT, u32) {
    match (ten_bit, yuv444) {
        (false, false) => (DXGI_FORMAT_NV12, 1),
        (true, false) => (DXGI_FORMAT_P010, 1),
        (false, true) => (DXGI_FORMAT_AYUV, 1),
        (true, true) => (DXGI_FORMAT_R16_UINT, 3),
    }
}

pub(super) fn compile(entry: PCSTR, target: PCSTR) -> Result<ID3DBlob> {
    let text = include_bytes!("convert.hlsl");
    let mut blob = None;
    let mut errors = None;
    unsafe {
        if let Err(e) = D3DCompile(
            text.as_ptr().cast(),
            text.len(),
            PCSTR::null(),
            None,
            None,
            entry,
            target,
            0,
            0,
            &mut blob,
            Some(&mut errors),
        ) {
            if let Some(errors) = errors {
                eprintln!(
                    "{}",
                    String::from_utf8_lossy(std::slice::from_raw_parts(
                        errors.GetBufferPointer().cast(),
                        errors.GetBufferSize()
                    ))
                );
            }
            return Err(e.into());
        }
    }
    blob.context("compiling SDR conversion shader")
}
pub(super) fn bytecode(blob: &ID3DBlob) -> &[u8] {
    unsafe { std::slice::from_raw_parts(blob.GetBufferPointer().cast(), blob.GetBufferSize()) }
}
pub(super) fn texture(
    device: &ID3D11Device,
    desc: &D3D11_TEXTURE2D_DESC,
) -> Result<ID3D11Texture2D> {
    let mut result = None;
    unsafe { device.CreateTexture2D(desc, None, Some(&mut result)) }?;
    result.context("creating conversion texture")
}
struct Plane {
    target: ID3D11Texture2D,
    view: ID3D11RenderTargetView,
    staging: Option<ID3D11Texture2D>,
    shader: ID3D11PixelShader,
    viewport: D3D11_VIEWPORT,
    rows: ImageRows,
}
impl Plane {
    fn new(
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        desc: D3D11_TEXTURE2D_DESC,
        entry: PCSTR,
        viewport: D3D11_VIEWPORT,
        black: [f32; 4],
        nv12: Option<&ID3D11Texture2D>,
    ) -> Result<Self> {
        let (target, staging) = if let Some(t) = nv12 {
            (t.clone(), None)
        } else {
            (
                texture(device, &desc)?,
                Some(texture(
                    device,
                    &D3D11_TEXTURE2D_DESC {
                        Usage: D3D11_USAGE_STAGING,
                        BindFlags: 0,
                        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                        ..desc
                    },
                )?),
            )
        };
        let mut view = None;
        let mut shader = None;
        unsafe {
            let description = D3D11_RENDER_TARGET_VIEW_DESC {
                Format: desc.Format,
                ViewDimension: D3D11_RTV_DIMENSION_TEXTURE2D,
                ..Default::default()
            };
            device.CreateRenderTargetView(&target, Some(&description), Some(&mut view))?;
            let view = view.context("creating plane render target")?;
            ctx.ClearRenderTargetView(&view, &black);
            device.CreatePixelShader(
                bytecode(&compile(entry, s!("ps_5_0"))?),
                None,
                Some(&mut shader),
            )?;
            Ok(Self {
                target,
                view,
                staging,
                shader: shader.context("creating plane pixel shader")?,
                viewport,
                rows: ImageRows::new(desc.Width, desc.Height, match desc.Format {
                    DXGI_FORMAT_R8_UNORM | DXGI_FORMAT_R8_UINT => 1,
                    DXGI_FORMAT_R8G8_UNORM | DXGI_FORMAT_R16_UNORM | DXGI_FORMAT_R16_UINT => 2,
                    DXGI_FORMAT_R16G16_UNORM | DXGI_FORMAT_R8G8B8A8_UINT => 4,
                    _ => anyhow::bail!("unknown capture plane format {:?}", desc.Format),
                })?,
            })
        }
    }
    fn write(&self, ctx: &ID3D11DeviceContext, dst: &mut impl Write) -> Result<()> {
        unsafe {
            let mut m = Default::default();
            let staging = self
                .staging
                .as_ref()
                .context("no CPU readback on NVENC texture")?;
            ctx.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
            let result = self.rows.write_mapped(m.pData.cast(), m.RowPitch as usize, dst);
            ctx.Unmap(staging, 0);
            result?;
        }
        Ok(())
    }
}
pub struct Converter {
    ctx: ID3D11DeviceContext,
    copy_target: Option<ID3D11Texture2D>,
    sources: Vec<ID3D11ShaderResourceView>,
    vertex: ID3D11VertexShader,
    sampler: ID3D11SamplerState,
    constants: ID3D11Buffer,
    planes: Vec<Plane>,
    input_size: (u32, u32),
    format: DXGI_FORMAT,
}
impl Converter {
    pub fn raw(
        input: &ID3D11Texture2D,
        width: u32,
        height: u32,
        color: Colorspace,
        white: f32,
        rotation: u32,
        chroma444: bool,
    ) -> Result<Self> {
        Self::create(
            input, width, height, color, white, rotation, None, chroma444, &[],
        )
    }
    pub fn with_texture(
        input: &ID3D11Texture2D,
        width: u32,
        height: u32,
        color: Colorspace,
        white: f32,
        rotation: u32,
        planar: Option<&ID3D11Texture2D>,
    ) -> Result<Self> {
        Self::create(
            input, width, height, color, white, rotation, planar, false, &[],
        )
    }

    pub fn with_shared_textures(
        inputs: &[ID3D11Texture2D],
        width: u32,
        height: u32,
        color: Colorspace,
        white: f32,
        rotation: u32,
        planar: Option<&ID3D11Texture2D>,
    ) -> Result<Self> {
        Self::create(
            inputs.first().context("missing shared capture texture")?,
            width, height, color, white, rotation, planar, false, inputs,
        )
    }

    fn create(
        input: &ID3D11Texture2D,
        width: u32,
        height: u32,
        color: Colorspace,
        white: f32,
        rotation: u32,
        planar: Option<&ID3D11Texture2D>,
        raw444: bool,
        shared_inputs: &[ID3D11Texture2D],
    ) -> Result<Self> {
        unsafe {
            let device = input.GetDevice()?;
            let ctx = device.GetImmediateContext()?;
            let mut desc = Default::default();
            input.GetDesc(&mut desc);
            ensure!(
                matches!(
                    desc.Format,
                    DXGI_FORMAT_R16G16B16A16_FLOAT
                        | DXGI_FORMAT_B8G8R8A8_UNORM
                        | DXGI_FORMAT_B8G8R8X8_UNORM
                        | DXGI_FORMAT_R8G8B8A8_UNORM
                ) && desc.Width > 0
                    && desc.Height > 0,
                "unsupported desktop texture format"
            );
            let ten_bit = color.bit_depth == 10;
            ensure!(
                !color.is_hdr() || desc.Format == DXGI_FORMAT_R16G16B16A16_FLOAT,
                "HDR conversion requires linear FP16 capture"
            );
            let mut yuv444 = raw444;
            if let Some(target) = planar {
                let mut target_desc = Default::default();
                target.GetDesc(&mut target_desc);
                yuv444 = matches!(target_desc.Format, DXGI_FORMAT_AYUV | DXGI_FORMAT_R16_UINT);
                let (format, factor) = surface_format(ten_bit, yuv444);
                ensure!(
                    target_desc.Format == format
                        && target_desc.Width == width
                        && height.checked_mul(factor) == Some(target_desc.Height),
                    "encoder surface does not match conversion format"
                );
            }
            let input_size = (desc.Width, desc.Height);
            let copy_target = if shared_inputs.is_empty() {
                Some(texture(
                    &device,
                    &D3D11_TEXTURE2D_DESC {
                        Width: desc.Width,
                        Height: desc.Height,
                        ArraySize: 1,
                        MipLevels: 1,
                        SampleDesc: DXGI_SAMPLE_DESC {
                            Count: 1,
                            Quality: 0,
                        },
                        Format: desc.Format,
                        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                        ..Default::default()
                    },
                )?)
            } else {
                None
            };
            let textures = copy_target.as_ref().map(std::slice::from_ref).unwrap_or(shared_inputs);
            let sources = textures
                .iter()
                .map(|texture| {
                    let mut view = None;
                    device.CreateShaderResourceView(texture, None, Some(&mut view))?;
                    view.context("creating desktop texture view")
                })
                .collect::<Result<Vec<_>>>()?;
            let (sw, sh) = if rotation % 2 == 0 {
                input_size
            } else {
                (input_size.1, input_size.0)
            };
            let k = (width as f32 / sw as f32).min(height as f32 / sh as f32);
            let (fw, fh) = (sw as f32 * k, sh as f32 * k);
            let data = Constants {
                pq: color.is_hdr() as u32,
                ten_bit: ten_bit as u32,
                plane_height: height,
                pixel_shift: if planar.is_some() && ten_bit && yuv444 { 6 } else { 0 },
                fit: [
                    (width as f32 - fw) * 0.5,
                    (height as f32 - fh) * 0.5,
                    fw,
                    fh,
                ],
                colors: color.vectors(!yuv444),
                offset: [1. / fw, 1. / fh],
                rotation,
                white: if desc.Format == DXGI_FORMAT_R16G16B16A16_FLOAT {
                    white
                } else {
                    0.0
                },
            };
            let init = D3D11_SUBRESOURCE_DATA {
                pSysMem: std::ptr::from_ref(&data).cast(),
                ..Default::default()
            };
            let mut constants = None;
            device.CreateBuffer(
                &D3D11_BUFFER_DESC {
                    ByteWidth: size_of_val(&data) as u32,
                    Usage: D3D11_USAGE_IMMUTABLE,
                    BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                    ..Default::default()
                },
                Some(&init),
                Some(&mut constants),
            )?;
            let mut vertex = None;
            device.CreateVertexShader(
                bytecode(&compile(s!("main_vs"), s!("vs_5_0"))?),
                None,
                Some(&mut vertex),
            )?;
            let mut sampler = None;
            device.CreateSamplerState(
                &D3D11_SAMPLER_DESC {
                    Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                    AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                    AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                    AddressW: D3D11_TEXTURE_ADDRESS_WRAP,
                    ComparisonFunc: D3D11_COMPARISON_NEVER,
                    MaxLOD: f32::MAX,
                    ..Default::default()
                },
                Some(&mut sampler),
            )?;
            let plane_desc = |width, height, format| D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
                Format: format,
                MipLevels: 1,
                ArraySize: 1,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                ..Default::default()
            };
            let plane = |div: u32, fmt, entry, black| {
                let d = div as f32;
                Plane::new(
                    &device,
                    &ctx,
                    plane_desc(width / div, height / div, fmt),
                    entry,
                    D3D11_VIEWPORT {
                        TopLeftX: (width as f32 - fw) / (2. * d),
                        TopLeftY: (height as f32 - fh) / (2. * d),
                        Width: fw / d,
                        Height: fh / d,
                        MaxDepth: 1.,
                        ..Default::default()
                    },
                    black,
                    planar,
                )
            };
            let planes = if yuv444 {
                let (format, rows, shader) = if ten_bit {
                    (DXGI_FORMAT_R16_UINT, height * 3, s!("planar444"))
                } else if raw444 {
                    (DXGI_FORMAT_R8_UINT, height * 3, s!("planar444"))
                } else {
                    (DXGI_FORMAT_R8G8B8A8_UINT, height, s!("ayuv"))
                };
                vec![Plane::new(
                    &device,
                    &ctx,
                    plane_desc(width, rows, format),
                    shader,
                    D3D11_VIEWPORT {
                        Width: width as f32,
                        Height: rows as f32,
                        MaxDepth: 1.,
                        ..Default::default()
                    },
                    [0.; 4],
                    planar,
                )?]
            } else {
                let black = if ten_bit { 4096. / 65535. } else { 16. / 255. };
                let neutral = if ten_bit {
                    32768. / 65535.
                } else {
                    128. / 255.
                };
                let y = plane(
                    1,
                    if ten_bit {
                        DXGI_FORMAT_R16_UNORM
                    } else {
                        DXGI_FORMAT_R8_UNORM
                    },
                    s!("luma"),
                    [if color.full_range { 0. } else { black }, 0., 0., 0.],
                )?;
                let uv = plane(
                    2,
                    if ten_bit {
                        DXGI_FORMAT_R16G16_UNORM
                    } else {
                        DXGI_FORMAT_R8G8_UNORM
                    },
                    if sw > width || sh > height {
                        s!("chroma_downscaled")
                    } else {
                        s!("chroma_native")
                    },
                    [neutral, neutral, 0., 0.],
                )?;
                vec![y, uv]
            };
            Ok(Self {
                ctx,
                copy_target,
                sources,
                sampler: sampler.context("creating linear sampler")?,
                vertex: vertex.context("creating desktop vertex shader")?,
                constants: constants.context("creating color constants")?,
                planes,
                input_size,
                format: desc.Format,
            })
        }
    }
    pub fn read(&self, dst: &mut impl Write) -> Result<()> {
        for plane in &self.planes {
            plane.write(&self.ctx, dst)?;
        }
        Ok(())
    }
    pub fn render(&self, input: &ID3D11Texture2D, slice: u32) -> Result<()> {
        let target = self
            .copy_target
            .as_ref()
            .context("shared converter requires render_shared")?;
        unsafe {
            let mut d = Default::default();
            input.GetDesc(&mut d);
            ensure!(
                (d.Width, d.Height) == self.input_size
                    && d.Format == self.format
                    && slice < d.ArraySize,
                "capture output changed"
            );
            self.ctx
                .CopySubresourceRegion(target, 0, 0, 0, 0, input, slice * d.MipLevels, None);
        }
        self.draw(&self.sources[0]);
        Ok(())
    }

    /// Queues conversion directly from the bound shared input. The caller holds
    /// the reader lock until the queued GPU reads can safely be released.
    pub fn render_shared(&self, slot: usize) -> Result<()> {
        ensure!(
            self.copy_target.is_none(),
            "private converter requires a capture texture"
        );
        self.draw(self.sources.get(slot).context("missing shared capture view")?);
        Ok(())
    }

    fn draw(&self, source: &ID3D11ShaderResourceView) {
        let ctx = &self.ctx;
        unsafe {
            // DDA draws the hardware pointer on this immediate context between frames.
            ctx.ClearState();
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.VSSetShader(&self.vertex, None);
            ctx.VSSetConstantBuffers(0, Some(&[Some(self.constants.clone())]));
            ctx.PSSetConstantBuffers(0, Some(&[Some(self.constants.clone())]));
            ctx.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            ctx.PSSetShaderResources(0, Some(&[Some(source.clone())]));
            for plane in &self.planes {
                ctx.OMSetRenderTargets(Some(&[Some(plane.view.clone())]), None);
                ctx.PSSetShader(&plane.shader, None);
                ctx.RSSetViewports(Some(&[plane.viewport]));
                ctx.Draw(3, 0);
                if let Some(staging) = &plane.staging {
                    ctx.CopyResource(staging, &plane.target);
                }
            }
            ctx.ClearState();
        }
    }
}
