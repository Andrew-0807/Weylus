//! GPU colour conversion and scaling (O3: replaces swscale, the three-scaler filtergraph, the
//! `ParallelCsc` worker-thread block, and `scale_cuda`/`scale_npp`).
//!
//! Hardware encoders want NV12; capture gives us BGRA. `ID3D11VideoProcessor` does that conversion
//! *and* any downscale in a single blt on the GPU, which is why one component replaces four. The
//! CPU never touches a pixel on the capture path; the byte-upload entry point exists only for the
//! GDI recorder, which has no texture to hand us in the first place.

use std::mem::ManuallyDrop;

use windows::core::{Interface, Result};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;

/// Number of NV12 textures we rotate through. The encoder MFT reads its input asynchronously, so
/// reusing a single texture would let the next blt overwrite a frame still being encoded.
const POOL: usize = 4;

/// Input colour space: full-range RGB. Bitfield layout is `Usage(1) | RGB_Range(1) |
/// YCbCr_Matrix(1) | YCbCr_xvYCC(1) | Nominal_Range(2)`; all zero means playback + full-range RGB.
const CS_RGB_FULL: u32 = 0;

/// Output colour space: BT.709 studio range (`YCbCr_Matrix = 1`, `Nominal_Range = 1`).
///
/// Calibration knob: this must agree with what the encoder signals in the bitstream VUI
/// (`mft.rs` sets `MF_MT_VIDEO_NOMINAL_RANGE` to the matching 16-235). Disagreement does not fail,
/// it just shows as washed-out or crushed colour on the client.
const CS_YCBCR_BT709_STUDIO: u32 = (1 << 2) | (1 << 4);

/// Pixel layout of a CPU-side frame handed to [`Converter::upload`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CpuFormat {
    /// 4 bytes per pixel, blue first (`PixelProvider::BGR0`/`BGR0S`).
    Bgra,
    /// 4 bytes per pixel, red first (`PixelProvider::RGB0`).
    Rgba,
}

impl CpuFormat {
    fn dxgi(self) -> DXGI_FORMAT {
        match self {
            CpuFormat::Bgra => DXGI_FORMAT_B8G8R8A8_UNORM,
            CpuFormat::Rgba => DXGI_FORMAT_R8G8B8A8_UNORM,
        }
    }
}

pub struct Converter {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    video_device: ID3D11VideoDevice,
    video_context: ID3D11VideoContext,
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    /// NV12 output ring plus each texture's pre-built output view.
    out: Vec<(ID3D11Texture2D, ID3D11VideoProcessorOutputView)>,
    next: usize,
    /// Staging texture for [`Converter::upload`], created lazily and only for the CPU path.
    staging: Option<(ID3D11Texture2D, CpuFormat)>,
    width_in: u32,
    height_in: u32,
    width_out: u32,
    height_out: u32,
}

impl Converter {
    /// Build a converter on `device`. `*_in` is the capture size, `*_out` the encode size; when
    /// they differ the video processor scales during the same blt.
    pub fn new(
        device: &ID3D11Device,
        width_in: u32,
        height_in: u32,
        width_out: u32,
        height_out: u32,
    ) -> Result<Self> {
        let video_device: ID3D11VideoDevice = device.cast()?;
        let context = unsafe { device.GetImmediateContext()? };
        let video_context: ID3D11VideoContext = context.cast()?;

        let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputWidth: width_in,
            InputHeight: height_in,
            OutputWidth: width_out,
            OutputHeight: height_out,
            Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
            ..Default::default()
        };
        let enumerator = unsafe { video_device.CreateVideoProcessorEnumerator(&desc)? };
        let processor = unsafe { video_device.CreateVideoProcessor(&enumerator, 0)? };

        unsafe {
            video_context.VideoProcessorSetStreamFrameFormat(
                &processor,
                0,
                D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            );
            video_context.VideoProcessorSetStreamColorSpace(
                &processor,
                0,
                &D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
                    _bitfield: CS_RGB_FULL,
                },
            );
            video_context.VideoProcessorSetOutputColorSpace(
                &processor,
                &D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
                    _bitfield: CS_YCBCR_BT709_STUDIO,
                },
            );
            // Without an explicit dest rect some drivers letterbox instead of scaling to fill.
            video_context.VideoProcessorSetStreamDestRect(
                &processor,
                0,
                true,
                Some(&windows::Win32::Foundation::RECT {
                    left: 0,
                    top: 0,
                    right: width_out as i32,
                    bottom: height_out as i32,
                }),
            );
        }

        let mut out = Vec::with_capacity(POOL);
        for _ in 0..POOL {
            let tex = create_texture(
                device,
                width_out,
                height_out,
                DXGI_FORMAT_NV12,
                D3D11_BIND_RENDER_TARGET,
                D3D11_USAGE_DEFAULT,
                D3D11_CPU_ACCESS_FLAG(0),
            )?;
            let view_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                ..Default::default()
            };
            let mut view = None;
            unsafe {
                video_device.CreateVideoProcessorOutputView(
                    &tex,
                    &enumerator,
                    &view_desc,
                    Some(&mut view),
                )?
            };
            out.push((
                tex,
                view.expect("CreateVideoProcessorOutputView returned None"),
            ));
        }

        Ok(Self {
            device: device.clone(),
            context,
            video_device,
            video_context,
            enumerator,
            processor,
            out,
            next: 0,
            staging: None,
            width_in,
            height_in,
            width_out,
            height_out,
        })
    }

    pub fn size_out(&self) -> (u32, u32) {
        (self.width_out, self.height_out)
    }

    /// Convert (and scale) one BGRA texture into the next NV12 texture of the ring, returning it.
    /// `subresource` is the array slice of `src` to read.
    pub fn convert(&mut self, src: &ID3D11Texture2D, subresource: u32) -> Result<ID3D11Texture2D> {
        let mut in_view = None;
        let in_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPIV {
                    MipSlice: 0,
                    ArraySlice: subresource,
                },
            },
        };
        unsafe {
            self.video_device.CreateVideoProcessorInputView(
                src,
                &self.enumerator,
                &in_desc,
                Some(&mut in_view),
            )?
        };

        let slot = self.next;
        self.next = (self.next + 1) % self.out.len();
        let (tex, out_view) = &self.out[slot];

        // Held in a Vec, not an array, purely so the input view can be moved back out afterwards:
        // `pInputSurface` is a `ManuallyDrop`, so nothing releases it unless we do, and a leaked
        // COM reference per frame would exhaust the driver's view pool within minutes.
        let mut streams = vec![D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            pInputSurface: ManuallyDrop::new(in_view),
            ..Default::default()
        }];
        let result = unsafe {
            self.video_context
                .VideoProcessorBlt(&self.processor, out_view, 0, &streams)
        };
        let stream = streams.pop().unwrap();
        drop(ManuallyDrop::into_inner(stream.pInputSurface));
        result?;

        Ok(tex.clone())
    }

    /// CPU entry point: copy a system-memory frame into a GPU texture, then run [`Self::convert`].
    /// Only the GDI recorder needs this; every DXGI path hands us a texture directly.
    pub fn upload(
        &mut self,
        data: &[u8],
        stride: usize,
        format: CpuFormat,
    ) -> Result<ID3D11Texture2D> {
        // Recreate the upload texture if the pixel order changed (it does not within a session).
        //
        // USAGE_DEFAULT, not USAGE_DYNAMIC: `CreateVideoProcessorInputView` rejects CPU-writable
        // textures with E_INVALIDARG, so we push pixels with `UpdateSubresource` (which takes a
        // source row pitch, so a padded capture stride costs nothing extra) instead of Map/Unmap.
        //
        // BIND_RENDER_TARGET, not BIND_SHADER_RESOURCE: measured on this NVIDIA driver, an input
        // view over a SHADER_RESOURCE-only texture also fails E_INVALIDARG. This matches what the
        // DXGI capturer already creates, so both paths feed the processor the same kind of texture.
        if self.staging.as_ref().map(|(_, f)| *f) != Some(format) {
            let tex = create_texture(
                &self.device,
                self.width_in,
                self.height_in,
                format.dxgi(),
                D3D11_BIND_RENDER_TARGET,
                D3D11_USAGE_DEFAULT,
                D3D11_CPU_ACCESS_FLAG(0),
            )?;
            self.staging = Some((tex, format));
        }
        let tex = self.staging.as_ref().unwrap().0.clone();

        // saturating: a zero-height converter cannot exist (the enumerator rejects it), but an
        // underflow here would be a panic on the video thread rather than a dropped frame.
        let needed =
            stride * (self.height_in as usize).saturating_sub(1) + (self.width_in as usize) * 4;
        if data.len() < needed {
            return Err(windows::core::Error::from(
                windows::Win32::Foundation::E_INVALIDARG,
            ));
        }
        unsafe {
            self.context.UpdateSubresource(
                &tex,
                0,
                None,
                data.as_ptr() as *const std::ffi::c_void,
                stride as u32,
                0,
            );
        }
        self.convert(&tex, 0)
    }
}

fn create_texture(
    device: &ID3D11Device,
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
    bind: D3D11_BIND_FLAG,
    usage: D3D11_USAGE,
    cpu_access: D3D11_CPU_ACCESS_FLAG,
) -> Result<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: usage,
        BindFlags: bind.0 as u32,
        CPUAccessFlags: cpu_access.0 as u32,
        MiscFlags: 0,
    };
    let mut tex = None;
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut tex))? };
    Ok(tex.expect("CreateTexture2D returned None"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;

    fn device() -> Option<ID3D11Device> {
        let mut device = None;
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                windows::Win32::Foundation::HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )
            .ok()?;
        }
        device
    }

    /// Blt a known solid colour and read the NV12 result back. This is the check that the colour
    /// matrix and the pool plumbing are right: a broken conversion still "works" end to end and
    /// only shows up as wrong colour on a client, which is exactly the bug that hides for weeks.
    #[test]
    #[ignore = "needs a GPU with video-processor support"]
    fn converts_solid_red_to_the_expected_nv12_luma() {
        let device = match device() {
            Some(d) => d,
            None => {
                println!("SKIP: no D3D11 hardware device");
                return;
            }
        };
        let (w, h) = (64u32, 64u32);
        let mut conv = Converter::new(&device, w, h, w, h).expect("converter");

        // Opaque red in BGRA byte order.
        let src = vec![[0u8, 0, 255, 255]; (w * h) as usize].concat();
        let nv12 = conv
            .upload(&src, (w * 4) as usize, CpuFormat::Bgra)
            .expect("upload+convert");

        // Copy into a CPU-readable texture and inspect the luma plane.
        let staging = create_texture(
            &device,
            w,
            h,
            DXGI_FORMAT_NV12,
            D3D11_BIND_FLAG(0),
            D3D11_USAGE_STAGING,
            D3D11_CPU_ACCESS_READ,
        )
        .expect("staging");
        let ctx = unsafe { device.GetImmediateContext() }.unwrap();
        unsafe { ctx.CopyResource(&staging, &nv12) };
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe { ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)) }.expect("map");
        let y = unsafe { *(mapped.pData as *const u8) };
        let u = unsafe { *(mapped.pData as *const u8).add(mapped.RowPitch as usize * h as usize) };
        let v =
            unsafe { *(mapped.pData as *const u8).add(mapped.RowPitch as usize * h as usize + 1) };
        unsafe { ctx.Unmap(&staging, 0) };

        println!("red -> Y={y} U={u} V={v}");
        // BT.709 studio range: full red is Y=63, U=102, V=240. Allow driver rounding slack.
        assert!((y as i32 - 63).abs() <= 4, "luma {y} is not BT.709 red");
        assert!((v as i32 - 240).abs() <= 6, "Cr {v} is not BT.709 red");
        assert!((u as i32 - 102).abs() <= 6, "Cb {u} is not BT.709 red");
    }
}
