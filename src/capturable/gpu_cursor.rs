//! Draws the mouse cursor onto a captured frame with D3D11 shaders.
//!
//! Desktop Duplication reports the cursor shape and position separately from the desktop image.
//! The CPU touches the shape only when it changes. Each frame is two GPU draws into the cursor's
//! rectangle: one alpha-blended, and one that inverts the pixels of text-style cursors.

#![cfg(target_os = "windows")]

use std::mem::{size_of, transmute, zeroed};
use std::ptr;

use winapi::ctypes::c_void;
use winapi::shared::basetsd::SIZE_T;
use winapi::shared::dxgiformat::DXGI_FORMAT_B8G8R8A8_UNORM;
use winapi::shared::dxgitype::DXGI_SAMPLE_DESC;
use winapi::shared::minwindef::UINT;
use winapi::um::d3d11::*;
use winapi::um::d3dcommon::{ID3DBlob, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP};
use winapi::um::libloaderapi::{GetProcAddress, LoadLibraryExA};
use winapi::um::winnt::{HRESULT, LPCSTR};
use wio::com::ComPtr;

const SHADERS: &str = r#"
Texture2D<float4> cursor : register(t0);
struct V { float4 pos : SV_Position; float2 uv : TEXCOORD0; };
V vs(uint id : SV_VertexID) {
    V o;
    o.uv = float2(id & 1, id >> 1);
    o.pos = float4(o.uv.x * 2 - 1, 1 - o.uv.y * 2, 0, 1);
    return o;
}
float4 texel(float2 uv) {
    uint w, h;
    cursor.GetDimensions(w, h);
    return cursor.Load(int3(min(uint2(uv * float2(w, h)), uint2(w - 1, h - 1)), 0));
}
float4 color(V i) : SV_Target { return texel(i.uv); }
float4 invert(V i) : SV_Target {
    float4 c = texel(i.uv);
    return float4(c.a == 0 ? c.rgb : float3(0, 0, 0), 1);
}
"#;

const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x0000_0800;
const COLOR_WRITE_RGB: u8 = 0x7;

const SHAPE_MONOCHROME: u32 = 1;
const SHAPE_COLOR: u32 = 2;
const SHAPE_MASKED_COLOR: u32 = 4;

type D3DCompile = unsafe extern "system" fn(
    *const c_void,
    SIZE_T,
    LPCSTR,
    *const c_void,
    *mut c_void,
    LPCSTR,
    LPCSTR,
    UINT,
    UINT,
    *mut *mut ID3DBlob,
    *mut *mut ID3DBlob,
) -> HRESULT;

/// A cursor as BGRA. `a > 0` pixels alpha-blend. `a == 0` pixels hold an invert mask in RGB.
#[derive(Debug, PartialEq, Eq)]
struct CursorImage {
    width: u32,
    height: u32,
    bgra: Vec<u8>,
}

/// Converts a Desktop Duplication pointer shape. `None` when the buffer is smaller than its
/// dimensions claim.
fn convert_shape(
    kind: u32,
    width: u32,
    height: u32,
    pitch: u32,
    data: &[u8],
) -> Option<CursorImage> {
    let (w, h, p) = (width as usize, height as usize, pitch as usize);
    if w == 0 || h == 0 || p.checked_mul(h)? > data.len() {
        return None;
    }
    match kind {
        SHAPE_MONOCHROME => {
            // The AND mask is the top half of the buffer and the XOR mask the bottom half.
            let rows = h / 2;
            if rows == 0 || p * 8 < w {
                return None;
            }
            let bit = |row: usize, x: usize| data[row * p + x / 8] & (0x80 >> (x % 8)) != 0;
            let mut bgra = Vec::with_capacity(w * rows * 4);
            for y in 0..rows {
                for x in 0..w {
                    bgra.extend_from_slice(match (bit(y, x), bit(rows + y, x)) {
                        (false, false) => &[0, 0, 0, 255],
                        (false, true) => &[255, 255, 255, 255],
                        (true, false) => &[0, 0, 0, 0],
                        (true, true) => &[255, 255, 255, 0],
                    });
                }
            }
            Some(CursorImage {
                width,
                height: rows as u32,
                bgra,
            })
        }
        SHAPE_COLOR | SHAPE_MASKED_COLOR => {
            if p < w.checked_mul(4)? {
                return None;
            }
            let mut bgra = Vec::with_capacity(w * h * 4);
            for y in 0..h {
                for &[b, g, r, a] in data[y * p..y * p + w * 4].as_chunks::<4>().0 {
                    bgra.extend_from_slice(&match (kind, a) {
                        (SHAPE_COLOR, 0) => [0, 0, 0, 0],
                        (SHAPE_COLOR, a) => [b, g, r, a],
                        (_, 0) => [b, g, r, 255],
                        _ => [b, g, r, 0],
                    });
                }
            }
            Some(CursorImage {
                width,
                height,
                bgra,
            })
        }
        _ => None,
    }
}

unsafe fn compile(api: D3DCompile, entry: &[u8], target: &[u8]) -> Option<ComPtr<ID3DBlob>> {
    let (mut code, mut errors) = (ptr::null_mut(), ptr::null_mut());
    let hr = api(
        SHADERS.as_ptr() as *const c_void,
        SHADERS.len(),
        ptr::null(),
        ptr::null(),
        ptr::null_mut(),
        entry.as_ptr() as LPCSTR,
        target.as_ptr() as LPCSTR,
        0,
        0,
        &mut code,
        &mut errors,
    );
    if !errors.is_null() {
        drop(ComPtr::from_raw(errors));
    }
    (hr >= 0 && !code.is_null()).then(|| ComPtr::from_raw(code))
}

unsafe fn blend_state(
    device: &ID3D11Device,
    src: D3D11_BLEND,
    dest: D3D11_BLEND,
) -> Option<ComPtr<ID3D11BlendState>> {
    let mut desc: D3D11_BLEND_DESC = zeroed();
    desc.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
        BlendEnable: 1,
        SrcBlend: src,
        DestBlend: dest,
        BlendOp: D3D11_BLEND_OP_ADD,
        SrcBlendAlpha: D3D11_BLEND_ONE,
        DestBlendAlpha: D3D11_BLEND_ZERO,
        BlendOpAlpha: D3D11_BLEND_OP_ADD,
        RenderTargetWriteMask: COLOR_WRITE_RGB,
    };
    let mut state = ptr::null_mut();
    (device.CreateBlendState(&desc, &mut state) >= 0 && !state.is_null())
        .then(|| ComPtr::from_raw(state))
}

pub struct GpuCursor {
    vs: ComPtr<ID3D11VertexShader>,
    ps_color: ComPtr<ID3D11PixelShader>,
    ps_invert: ComPtr<ID3D11PixelShader>,
    blend_color: ComPtr<ID3D11BlendState>,
    blend_invert: ComPtr<ID3D11BlendState>,
    target: ComPtr<ID3D11RenderTargetView>,
    shape: Option<(ComPtr<ID3D11ShaderResourceView>, u32, u32)>,
    position: Option<(i32, i32)>,
    visible: bool,
}

impl GpuCursor {
    /// Builds the pipeline for drawing into `target`. `None` makes the caller use its fallback.
    ///
    /// # Safety
    /// `device` must be the device that owns `target`.
    pub unsafe fn new(device: &ID3D11Device, target: *mut ID3D11Texture2D) -> Option<Self> {
        // System32 only: a compiler DLL planted beside the app must never load.
        let module = LoadLibraryExA(
            c"d3dcompiler_47.dll".as_ptr(),
            ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        );
        if module.is_null() {
            return None;
        }
        let proc = GetProcAddress(module, c"D3DCompile".as_ptr());
        if proc.is_null() {
            return None;
        }
        let api: D3DCompile = transmute(proc);
        let vs_code = compile(api, b"vs\0", b"vs_5_0\0")?;
        let color_code = compile(api, b"color\0", b"ps_5_0\0")?;
        let invert_code = compile(api, b"invert\0", b"ps_5_0\0")?;

        let (mut vs, mut ps_color, mut ps_invert) =
            (ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
        let created = device.CreateVertexShader(
            vs_code.GetBufferPointer(),
            vs_code.GetBufferSize(),
            ptr::null_mut(),
            &mut vs,
        ) >= 0
            && device.CreatePixelShader(
                color_code.GetBufferPointer(),
                color_code.GetBufferSize(),
                ptr::null_mut(),
                &mut ps_color,
            ) >= 0
            && device.CreatePixelShader(
                invert_code.GetBufferPointer(),
                invert_code.GetBufferSize(),
                ptr::null_mut(),
                &mut ps_invert,
            ) >= 0;
        let vs = (!vs.is_null()).then(|| ComPtr::from_raw(vs));
        let ps_color = (!ps_color.is_null()).then(|| ComPtr::from_raw(ps_color));
        let ps_invert = (!ps_invert.is_null()).then(|| ComPtr::from_raw(ps_invert));
        if !created {
            return None;
        }

        let mut rtv = ptr::null_mut();
        if device.CreateRenderTargetView(target as *mut _, ptr::null(), &mut rtv) < 0
            || rtv.is_null()
        {
            return None;
        }
        Some(Self {
            vs: vs?,
            ps_color: ps_color?,
            ps_invert: ps_invert?,
            blend_color: blend_state(device, D3D11_BLEND_SRC_ALPHA, D3D11_BLEND_INV_SRC_ALPHA)?,
            blend_invert: blend_state(
                device,
                D3D11_BLEND_INV_DEST_COLOR,
                D3D11_BLEND_INV_SRC_COLOR,
            )?,
            target: ComPtr::from_raw(rtv),
            shape: None,
            position: None,
            visible: false,
        })
    }

    pub fn set_position(&mut self, x: i32, y: i32, visible: bool) {
        self.position = Some((x, y));
        self.visible = visible;
    }

    /// Uploads a new pointer shape. A shape that fails to convert keeps the previous one.
    ///
    /// # Safety
    /// `device` must be the device passed to [`GpuCursor::new`].
    pub unsafe fn set_shape(
        &mut self,
        device: &ID3D11Device,
        kind: u32,
        width: u32,
        height: u32,
        pitch: u32,
        data: &[u8],
    ) {
        let Some(image) = convert_shape(kind, width, height, pitch, data) else {
            return;
        };
        let desc = D3D11_TEXTURE2D_DESC {
            Width: image.width,
            Height: image.height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_IMMUTABLE,
            BindFlags: D3D11_BIND_SHADER_RESOURCE,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let init = D3D11_SUBRESOURCE_DATA {
            pSysMem: image.bgra.as_ptr() as *const c_void,
            SysMemPitch: image.width * size_of::<u32>() as u32,
            SysMemSlicePitch: 0,
        };
        let mut tex = ptr::null_mut();
        if device.CreateTexture2D(&desc, &init, &mut tex) < 0 || tex.is_null() {
            return;
        }
        let tex = ComPtr::from_raw(tex);
        let mut srv = ptr::null_mut();
        if device.CreateShaderResourceView(tex.as_raw() as *mut _, ptr::null(), &mut srv) >= 0
            && !srv.is_null()
        {
            self.shape = Some((ComPtr::from_raw(srv), image.width, image.height));
        }
    }

    /// Draws the cursor into the target. Returns `false` when the shape or position is not known
    /// yet, so the caller can use its fallback. A hidden cursor counts as drawn.
    ///
    /// # Safety
    /// `context` must be the immediate context of the device passed to [`GpuCursor::new`].
    pub unsafe fn draw(&self, context: &ID3D11DeviceContext) -> bool {
        let (Some((srv, width, height)), Some((x, y))) = (self.shape.as_ref(), self.position)
        else {
            return false;
        };
        if !self.visible {
            return true;
        }
        let viewport = D3D11_VIEWPORT {
            TopLeftX: x as f32,
            TopLeftY: y as f32,
            Width: *width as f32,
            Height: *height as f32,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        };
        let rtv = self.target.as_raw();
        let view = srv.as_raw();
        context.IASetInputLayout(ptr::null_mut());
        context.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
        context.VSSetShader(self.vs.as_raw(), ptr::null(), 0);
        context.RSSetState(ptr::null_mut());
        context.RSSetViewports(1, &viewport);
        context.PSSetShaderResources(0, 1, &view);
        context.OMSetDepthStencilState(ptr::null_mut(), 0);
        context.OMSetRenderTargets(1, &rtv, ptr::null_mut());
        for (ps, blend) in [
            (&self.ps_color, &self.blend_color),
            (&self.ps_invert, &self.blend_invert),
        ] {
            context.PSSetShader(ps.as_raw(), ptr::null(), 0);
            context.OMSetBlendState(blend.as_raw(), &[1.0; 4], 0xFFFF_FFFF);
            context.Draw(4, 0);
        }
        // The encoder reads the target next, which D3D11 refuses while it is still bound.
        let no_view: *mut ID3D11ShaderResourceView = ptr::null_mut();
        let no_target: *mut ID3D11RenderTargetView = ptr::null_mut();
        context.PSSetShaderResources(0, 1, &no_view);
        context.OMSetRenderTargets(1, &no_target, ptr::null_mut());
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monochrome_maps_and_xor_bits() {
        // Four pixels on one row: AND 0011, XOR 0101.
        let image = convert_shape(SHAPE_MONOCHROME, 4, 2, 1, &[0b0011_0000, 0b0101_0000]).unwrap();
        assert_eq!((image.width, image.height), (4, 1));
        assert_eq!(
            image.bgra,
            [0, 0, 0, 255, 255, 255, 255, 255, 0, 0, 0, 0, 255, 255, 255, 0]
        );
    }

    #[test]
    fn color_clears_rgb_of_transparent_pixels() {
        let image = convert_shape(SHAPE_COLOR, 2, 1, 8, &[9, 8, 7, 0, 1, 2, 3, 128]).unwrap();
        assert_eq!(image.bgra, [0, 0, 0, 0, 1, 2, 3, 128]);
    }

    #[test]
    fn masked_color_separates_opaque_and_invert_pixels() {
        let image =
            convert_shape(SHAPE_MASKED_COLOR, 2, 1, 8, &[1, 2, 3, 0, 4, 5, 6, 255]).unwrap();
        assert_eq!(image.bgra, [1, 2, 3, 255, 4, 5, 6, 0]);
    }

    #[test]
    fn rejects_shapes_larger_than_their_buffer() {
        assert!(convert_shape(SHAPE_COLOR, 4, 4, 16, &[0; 8]).is_none());
        assert!(convert_shape(SHAPE_COLOR, 4, 1, 8, &[0; 8]).is_none());
        assert!(convert_shape(SHAPE_MONOCHROME, 16, 2, 1, &[0; 2]).is_none());
        assert!(convert_shape(SHAPE_COLOR, 0, 1, 4, &[0; 4]).is_none());
        assert!(convert_shape(99, 1, 1, 4, &[0; 4]).is_none());
    }
}
