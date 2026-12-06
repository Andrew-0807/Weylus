#[cfg(target_os = "windows")]
use std::mem::zeroed;
#[cfg(target_os = "windows")]
use std::ptr;
#[cfg(target_os = "windows")]
use winapi::shared::dxgi::{
    CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory1, IDXGIOutput, IDXGIResource, IDXGISurface1,
    IID_IDXGIFactory1, IID_IDXGISurface1,
};
#[cfg(target_os = "windows")]
use winapi::shared::dxgi1_2::{
    IDXGIOutput1, IDXGIOutputDuplication, IID_IDXGIOutput1, DXGI_OUTDUPL_FRAME_INFO,
    DXGI_OUTDUPL_POINTER_SHAPE_INFO,
};
#[cfg(target_os = "windows")]
use winapi::shared::dxgiformat::DXGI_FORMAT_B8G8R8A8_UNORM;
#[cfg(target_os = "windows")]
use winapi::shared::winerror::*;
#[cfg(target_os = "windows")]
use winapi::um::d3d11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, IID_ID3D11Texture2D,
    D3D11_BIND_RENDER_TARGET, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ,
    D3D11_RESOURCE_MISC_GDI_COMPATIBLE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
};
#[cfg(target_os = "windows")]
use winapi::um::d3dcommon::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0};
#[cfg(target_os = "windows")]
use wio::com::ComPtr;

#[cfg(target_os = "windows")]
pub struct DirectDxgiCapturer {
    output_index: u8,
    device: Option<ComPtr<ID3D11Device>>,
    context: Option<ComPtr<ID3D11DeviceContext>>,
    duplication: Option<ComPtr<IDXGIOutputDuplication>>,
    staging: Option<ComPtr<ID3D11Texture2D>>,
    width: usize,
    height: usize,
    // Zero-copy GPU path: the currently-acquired desktop texture, held alive across the encode
    // (nvenc copies from it) and released on the next acquire. `outstanding` tracks the DXGI
    // frame lease that must be ReleaseFrame'd before the next AcquireNextFrame.
    acquired_tex: Option<ComPtr<ID3D11Texture2D>>,
    outstanding: bool,
    // Cursor overlay (zero-copy + visible cursor): DXGI duplication excludes the OS cursor, so when
    // cursor capture is on we copy the desktop into this owned texture and draw the cursor onto it
    // with shaders. It stays GDI-compatible for the DrawIconEx fallback. Sized to the output.
    cursor_tex: Option<ComPtr<ID3D11Texture2D>>,
    gpu_cursor: Option<super::gpu_cursor::GpuCursor>,
    // Set when the shader pipeline failed, so it is not rebuilt on every frame.
    gpu_cursor_failed: bool,
    // Output's desktop origin (physical px, DPI-aware) for translating the global cursor position.
    out_left: i32,
    out_top: i32,
    // When duplication is lost, re-initialising costs a DXGI factory, a D3D11 device and a
    // staging texture. Without a floor between attempts the capture loop retries that every
    // frame for as long as the cause persists (fullscreen/protected content, topology churn),
    // which burns more CPU than streaming does. Timestamp of the last attempt.
    last_init_attempt: Option<std::time::Instant>,
    // The first frame after (re)initialising duplication is always delivered, even if DXGI
    // reports no present. Otherwise a stream that starts on a motionless desktop would show
    // nothing at all until something on screen changed.
    first_frame_pending: bool,
}

/// Minimum spacing between DXGI re-initialisation attempts after access loss.
// ponytail: flat interval, not exponential backoff; a fixed floor is enough to bound the cost.
#[cfg(target_os = "windows")]
const INIT_RETRY_INTERVAL: std::time::Duration = std::time::Duration::from_millis(500);

#[cfg(target_os = "windows")]
impl DirectDxgiCapturer {
    pub fn new(output_index: u8) -> Option<Self> {
        let mut capturer = Self {
            output_index,
            device: None,
            context: None,
            duplication: None,
            staging: None,
            width: 0,
            height: 0,
            acquired_tex: None,
            outstanding: false,
            cursor_tex: None,
            gpu_cursor: None,
            gpu_cursor_failed: false,
            out_left: 0,
            out_top: 0,
            last_init_attempt: None,
            first_frame_pending: true,
        };

        if capturer.init_dxgi() {
            Some(capturer)
        } else {
            None
        }
    }

    fn init_dxgi(&mut self) -> bool {
        unsafe {
            let mut factory_ptr = ptr::null_mut();
            let hr = CreateDXGIFactory1(&IID_IDXGIFactory1, &mut factory_ptr);
            if hr < 0 || factory_ptr.is_null() {
                return false;
            }
            let factory = ComPtr::from_raw(factory_ptr as *mut IDXGIFactory1);

            let mut adapter_idx = 0;
            let mut target_output: Option<ComPtr<IDXGIOutput>> = None;
            let mut target_adapter: Option<ComPtr<IDXGIAdapter1>> = None;
            let mut current_output_idx = 0;

            loop {
                let mut adapter_ptr = ptr::null_mut();
                if factory.EnumAdapters1(adapter_idx, &mut adapter_ptr) < 0 || adapter_ptr.is_null()
                {
                    break;
                }
                let adapter = ComPtr::from_raw(adapter_ptr);

                for out_idx in 0.. {
                    let mut output_ptr = ptr::null_mut();
                    if adapter.EnumOutputs(out_idx, &mut output_ptr) < 0 || output_ptr.is_null() {
                        break;
                    }
                    let out = ComPtr::from_raw(output_ptr);
                    let mut desc = zeroed();
                    out.GetDesc(&mut desc);
                    if desc.AttachedToDesktop != 0 {
                        if current_output_idx == self.output_index {
                            self.out_left = desc.DesktopCoordinates.left;
                            self.out_top = desc.DesktopCoordinates.top;
                            target_output = Some(out);
                            target_adapter = Some(adapter.clone());
                            break;
                        }
                        current_output_idx += 1;
                    }
                }

                if target_output.is_some() {
                    break;
                }
                adapter_idx += 1;
            }

            let output = match target_output {
                Some(o) => o,
                None => return false,
            };
            let adapter = match target_adapter {
                Some(a) => a,
                None => return false,
            };

            let mut device_ptr = ptr::null_mut();
            let mut context_ptr = ptr::null_mut();
            let mut feature_level = D3D_FEATURE_LEVEL_11_0;
            let levels = [D3D_FEATURE_LEVEL_11_0];

            // VIDEO_SUPPORT is required for `ID3D11VideoDevice`, which the encoder's colour
            // conversion stage (`video::csc`) queries off this very device to turn the captured
            // BGRA texture into NV12 on the GPU. Without it that query fails E_NOINTERFACE and
            // the whole zero-copy path silently drops to the CPU.
            let hr = D3D11CreateDevice(
                adapter.as_raw() as *mut _,
                D3D_DRIVER_TYPE_UNKNOWN,
                ptr::null_mut(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                levels.as_ptr(),
                1,
                D3D11_SDK_VERSION,
                &mut device_ptr,
                &mut feature_level,
                &mut context_ptr,
            );

            if hr < 0 || device_ptr.is_null() || context_ptr.is_null() {
                return false;
            }

            let device = ComPtr::from_raw(device_ptr);
            let context = ComPtr::from_raw(context_ptr);

            let mut output1_ptr: *mut IDXGIOutput1 = ptr::null_mut();
            let hr = output.QueryInterface(
                &IID_IDXGIOutput1,
                &mut output1_ptr as *mut *mut IDXGIOutput1 as *mut *mut winapi::ctypes::c_void,
            );
            if hr < 0 || output1_ptr.is_null() {
                return false;
            }
            let output1 = ComPtr::from_raw(output1_ptr);

            let mut dupl_ptr = ptr::null_mut();
            let hr = output1.DuplicateOutput(device.as_raw() as *mut _, &mut dupl_ptr);
            if hr < 0 || dupl_ptr.is_null() {
                return false;
            }
            let duplication = ComPtr::from_raw(dupl_ptr);

            let mut dupl_desc = zeroed();
            duplication.GetDesc(&mut dupl_desc);
            let w = dupl_desc.ModeDesc.Width as usize;
            let h = dupl_desc.ModeDesc.Height as usize;

            if w == 0 || h == 0 {
                return false;
            }

            // Create staging texture
            let desc = D3D11_TEXTURE2D_DESC {
                Width: w as u32,
                Height: h as u32,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: winapi::shared::dxgitype::DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ,
                MiscFlags: 0,
            };

            let mut staging_ptr = ptr::null_mut();
            let hr = device.CreateTexture2D(&desc, ptr::null(), &mut staging_ptr);
            if hr < 0 || staging_ptr.is_null() {
                return false;
            }

            // These belong to the previous device and output size.
            self.cursor_tex = None;
            self.gpu_cursor = None;
            self.gpu_cursor_failed = false;
            self.device = Some(device);
            self.context = Some(context);
            self.duplication = Some(duplication);
            self.staging = Some(ComPtr::from_raw(staging_ptr));
            self.width = w;
            self.height = h;

            true
        }
    }

    /// Duplication is down and the next attempt isn't due yet. Park for (at most) the caller's
    /// own timeout before reporting failure, so it waits out the backoff in a sleep instead of
    /// hammering us in a tight retry loop — which would cost more CPU than the storm we're
    /// throttling.
    fn park_until_retry(&self, timeout_ms: u32) {
        let nap = park_duration(
            self.last_init_attempt,
            std::time::Instant::now(),
            timeout_ms,
        );
        if !nap.is_zero() {
            std::thread::sleep(nap);
        }
    }

    /// Re-establish duplication after access loss, but no more often than
    /// `INIT_RETRY_INTERVAL`. Returns whether duplication is usable now.
    fn reinit_dxgi(&mut self) -> bool {
        let now = std::time::Instant::now();
        if !retry_due(self.last_init_attempt, now) {
            return false;
        }
        self.last_init_attempt = Some(now);
        let ok = self.init_dxgi();
        if ok {
            self.first_frame_pending = true;
        }
        ok
    }

    pub fn geometry(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    /// The D3D11 device backing this capturer, shared with the zero-copy encoder so nvenc can
    /// register/copy our textures. Null before `init_dxgi`.
    pub fn device_ptr(&self) -> *mut std::ffi::c_void {
        self.device
            .as_ref()
            .map(|d| d.as_raw() as *mut std::ffi::c_void)
            .unwrap_or(std::ptr::null_mut())
    }

    /// Release a previously-acquired (deferred) desktop-duplication frame. Must run before the
    /// next AcquireNextFrame. Safe to call when nothing is outstanding.
    fn release_outstanding(&mut self) {
        if self.outstanding {
            if let Some(dupl) = self.duplication.as_ref() {
                unsafe {
                    dupl.ReleaseFrame();
                }
            }
            self.outstanding = false;
            self.acquired_tex = None;
        }
    }

    /// Zero-copy capture: block up to `timeout_ms` for a new desktop frame and, on success, return
    /// a raw `ID3D11Texture2D*` (subresource 0) that stays valid until the next call. The frame is
    /// held (not released) so the encoder can CopySubresourceRegion from it on the GPU; the next
    /// call releases it first. `Ok(None)` = no change within the timeout; `Err(())` = access lost.
    pub fn capture_texture(
        &mut self,
        timeout_ms: u32,
        draw_cursor: bool,
    ) -> Result<Option<*mut std::ffi::c_void>, ()> {
        if self.duplication.is_none() && !self.reinit_dxgi() {
            self.park_until_retry(timeout_ms);
            return Err(());
        }
        self.release_outstanding();
        let deadline =
            std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms as u64);
        loop {
            let timeout_ms = remaining_ms(deadline, std::time::Instant::now());
            // Clone the COM ptrs so we don't hold a borrow of `self` across the cursor-overlay path
            // (which needs &mut self to lazily create the overlay texture).
            let dupl = match self.duplication.as_ref() {
                Some(d) => d.clone(),
                None => return Err(()),
            };
            unsafe {
                let mut frame_info: DXGI_OUTDUPL_FRAME_INFO = zeroed();
                let mut resource_ptr: *mut IDXGIResource = ptr::null_mut();
                let hr = dupl.AcquireNextFrame(
                    timeout_ms,
                    &mut frame_info,
                    &mut resource_ptr as *mut *mut IDXGIResource as *mut *mut _,
                );
                if hr == DXGI_ERROR_WAIT_TIMEOUT {
                    return Ok(None);
                }
                if hr == DXGI_ERROR_ACCESS_LOST || hr == DXGI_ERROR_INVALID_CALL {
                    self.duplication = None;
                    self.staging = None;
                    return Err(());
                }
                if hr < 0 || resource_ptr.is_null() {
                    return Ok(None);
                }
                if draw_cursor {
                    self.update_gpu_cursor(&dupl, &frame_info);
                }
                // Pointer-only update: the desktop image is unchanged, so encoding it would send a
                // duplicate frame. Only worth capturing when we composite the cursor ourselves.
                if skip_cursor_only(
                    *frame_info.LastPresentTime.QuadPart(),
                    draw_cursor,
                    self.first_frame_pending,
                ) {
                    drop(ComPtr::from_raw(resource_ptr));
                    dupl.ReleaseFrame();
                    if timeout_ms == 0 {
                        return Ok(None);
                    }
                    continue;
                }
                let resource = ComPtr::from_raw(resource_ptr);
                let mut tex_ptr: *mut ID3D11Texture2D = ptr::null_mut();
                let hr = resource.QueryInterface(
                    &IID_ID3D11Texture2D,
                    &mut tex_ptr as *mut *mut ID3D11Texture2D as *mut *mut winapi::ctypes::c_void,
                );
                if hr < 0 || tex_ptr.is_null() {
                    dupl.ReleaseFrame();
                    return Ok(None);
                }
                let tex = ComPtr::from_raw(tex_ptr);
                // A frame is being delivered; later pointer-only updates may now be dropped.
                self.first_frame_pending = false;

                // Cursor-overlay path: copy the desktop into our owned GDI-compatible texture, draw the
                // OS cursor onto it, and hand that to the encoder. Because we copy, we can release the
                // DXGI frame immediately (no hold across the encode).
                if draw_cursor {
                    if let Some(owned) = self.ensure_cursor_tex() {
                        if let Some(context) = self.context.as_ref() {
                            context.CopyResource(owned.as_raw() as *mut _, tex.as_raw() as *mut _);
                        }
                        dupl.ReleaseFrame();
                        let drawn = match (self.gpu_cursor.as_ref(), self.context.as_ref()) {
                            (Some(cursor), Some(context)) => cursor.draw(context),
                            _ => false,
                        };
                        if !drawn {
                            self.draw_cursor_gdi(&owned);
                        }
                        return Ok(Some(owned.as_raw() as *mut std::ffi::c_void));
                    }
                    // Overlay texture unavailable: fall through to the plain hold path (no cursor).
                }

                let raw = tex.as_raw() as *mut std::ffi::c_void;
                // Hold the frame lease + texture alive until the next acquire (encoder reads from it).
                self.acquired_tex = Some(tex);
                self.outstanding = true;
                return Ok(Some(raw));
            }
        }
    }

    /// Feeds this frame's pointer position and any new shape to the shader cursor, building its
    /// pipeline on first use. Must run before the frame is released.
    unsafe fn update_gpu_cursor(
        &mut self,
        dupl: &ComPtr<IDXGIOutputDuplication>,
        info: &DXGI_OUTDUPL_FRAME_INFO,
    ) {
        if self.gpu_cursor.is_none() && !self.gpu_cursor_failed {
            let target = self.ensure_cursor_tex();
            self.gpu_cursor = match (self.device.as_ref(), target) {
                (Some(device), Some(target)) => {
                    super::gpu_cursor::GpuCursor::new(device, target.as_raw())
                }
                _ => None,
            };
            self.gpu_cursor_failed = self.gpu_cursor.is_none();
            if self.gpu_cursor_failed {
                tracing::warn!("GPU cursor unavailable; using the GDI cursor path.");
            }
        }
        let (Some(cursor), Some(device)) = (self.gpu_cursor.as_mut(), self.device.as_ref()) else {
            return;
        };
        if *info.LastMouseUpdateTime.QuadPart() != 0 {
            cursor.set_position(
                info.PointerPosition.Position.x,
                info.PointerPosition.Position.y,
                info.PointerPosition.Visible != 0,
            );
        }
        if info.PointerShapeBufferSize > 0 {
            let mut buf = vec![0u8; info.PointerShapeBufferSize as usize];
            let mut required = 0;
            let mut shape: DXGI_OUTDUPL_POINTER_SHAPE_INFO = zeroed();
            if dupl.GetFramePointerShape(
                info.PointerShapeBufferSize,
                buf.as_mut_ptr() as *mut _,
                &mut required,
                &mut shape,
            ) >= 0
            {
                cursor.set_shape(
                    device,
                    shape.Type,
                    shape.Width,
                    shape.Height,
                    shape.Pitch,
                    &buf,
                );
            }
        }
    }

    /// Lazily create (and cache) the owned GDI-compatible BGRA texture used for cursor compositing.
    /// GDI `GetDC` requires B8G8R8A8_UNORM + RENDER_TARGET + GDI_COMPATIBLE.
    fn ensure_cursor_tex(&mut self) -> Option<ComPtr<ID3D11Texture2D>> {
        if let Some(t) = self.cursor_tex.as_ref() {
            return Some(t.clone());
        }
        let device = self.device.as_ref()?;
        let desc = D3D11_TEXTURE2D_DESC {
            Width: self.width as u32,
            Height: self.height as u32,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: winapi::shared::dxgitype::DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_RENDER_TARGET,
            CPUAccessFlags: 0,
            MiscFlags: D3D11_RESOURCE_MISC_GDI_COMPATIBLE,
        };
        let mut ptr = ptr::null_mut();
        unsafe {
            if device.CreateTexture2D(&desc, ptr::null(), &mut ptr) < 0 || ptr.is_null() {
                return None;
            }
            let t = ComPtr::from_raw(ptr);
            self.cursor_tex = Some(t.clone());
            Some(t)
        }
    }

    /// Draw the current OS cursor onto `tex` via GDI interop. `GetDC` on the DXGI surface gives a
    /// device context over the GPU texture; `DrawIconEx` handles all cursor mask/alpha blending.
    fn draw_cursor_gdi(&self, tex: &ComPtr<ID3D11Texture2D>) {
        use winapi::um::winuser::{
            DrawIconEx, GetCursorInfo, GetIconInfo, GetPhysicalCursorPos, CURSORINFO,
            CURSOR_SHOWING, ICONINFO,
        };
        const DI_NORMAL: u32 = 0x0003;
        unsafe {
            let mut ci: CURSORINFO = zeroed();
            ci.cbSize = std::mem::size_of::<CURSORINFO>() as u32;
            if GetCursorInfo(&mut ci) == 0
                || (ci.flags & CURSOR_SHOWING) == 0
                || ci.hCursor.is_null()
            {
                return;
            }
            let mut pt = ci.ptScreenPos;
            if GetPhysicalCursorPos(&mut pt) == 0 {
                pt = ci.ptScreenPos;
            }
            let (mut hx, mut hy) = (0i32, 0i32);
            let mut ii: ICONINFO = zeroed();
            if GetIconInfo(ci.hCursor, &mut ii) != 0 {
                hx = ii.xHotspot as i32;
                hy = ii.yHotspot as i32;
                if !ii.hbmMask.is_null() {
                    winapi::um::wingdi::DeleteObject(ii.hbmMask as _);
                }
                if !ii.hbmColor.is_null() {
                    winapi::um::wingdi::DeleteObject(ii.hbmColor as _);
                }
            }
            let x = pt.x - self.out_left - hx;
            let y = pt.y - self.out_top - hy;

            let mut surf_ptr: *mut IDXGISurface1 = ptr::null_mut();
            if tex.QueryInterface(
                &IID_IDXGISurface1,
                &mut surf_ptr as *mut *mut IDXGISurface1 as *mut *mut winapi::ctypes::c_void,
            ) < 0
                || surf_ptr.is_null()
            {
                return;
            }
            let surf = ComPtr::from_raw(surf_ptr);
            let mut hdc = ptr::null_mut();
            // Discard=FALSE: keep the desktop we just copied in; draw the cursor over it.
            if surf.GetDC(0, &mut hdc) >= 0 && !hdc.is_null() {
                DrawIconEx(hdc, x, y, ci.hCursor, 0, 0, 0, ptr::null_mut(), DI_NORMAL);
                surf.ReleaseDC(ptr::null_mut());
            }
        }
    }

    /// Frame capture that blocks up to `timeout_ms` for the desktop to change.
    /// Returns `Ok(true)` if a new frame was captured and copied into `buf`.
    /// Returns `Ok(false)` if no new frame arrived within `timeout_ms`.
    /// Returns `Err` if access was lost (display mode reset / resolution change).
    /// Pass 0 for a non-blocking poll; a larger value sleeps in the GPU driver until a
    /// real update lands, which both lowers latency and idles the CPU on a static screen.
    /// `composite_cursor` mirrors the recorder's cursor setting: when false, pointer-only
    /// updates are skipped because they leave the desktop image identical.
    pub fn capture_frame(
        &mut self,
        buf: &mut Vec<u8>,
        timeout_ms: u32,
        composite_cursor: bool,
    ) -> Result<bool, ()> {
        if self.duplication.is_none() && !self.reinit_dxgi() {
            self.park_until_retry(timeout_ms);
            return Err(());
        }
        // Release any frame held by the zero-copy path before acquiring on the CPU path (a mode
        // switch, e.g. zero-copy encoder failed to open). No-op in steady CPU-only use.
        self.release_outstanding();

        // Cloned (AddRef'd), not borrowed, so the body can still touch `self` — e.g. to clear
        // `first_frame_pending` once a frame is actually delivered.
        let (dupl, context, staging) = match (
            self.duplication.as_ref(),
            self.device.as_ref(),
            self.context.as_ref(),
            self.staging.as_ref(),
        ) {
            (Some(d), Some(_), Some(ctx), Some(s)) => (d.clone(), ctx.clone(), s.clone()),
            _ => return Err(()),
        };

        unsafe {
            let mut frame_info: DXGI_OUTDUPL_FRAME_INFO = zeroed();
            let mut resource_ptr: *mut IDXGIResource = ptr::null_mut();

            // Block up to timeout_ms for the next desktop update (0 = non-blocking poll).
            let hr = dupl.AcquireNextFrame(
                timeout_ms,
                &mut frame_info,
                &mut resource_ptr as *mut *mut IDXGIResource as *mut *mut _,
            );

            if hr == DXGI_ERROR_WAIT_TIMEOUT {
                // No update within the timeout window.
                return Ok(false);
            }

            if hr == DXGI_ERROR_ACCESS_LOST || hr == DXGI_ERROR_INVALID_CALL {
                // Resolution changed or desktop switch; reset for re-init
                self.duplication = None;
                self.staging = None;
                return Err(());
            }

            if hr < 0 || resource_ptr.is_null() {
                return Ok(false);
            }

            // Pointer-only update: desktop image unchanged, so copying and re-encoding it would
            // send a duplicate frame. Skip unless we composite the cursor into the frame.
            // ponytail: returns instead of re-blocking for the remaining budget (the borrows here
            // don't survive a loop); the caller simply calls again, and an acquire+release per
            // mouse event is orders of magnitude cheaper than a capture+encode per mouse event.
            if skip_cursor_only(
                *frame_info.LastPresentTime.QuadPart(),
                composite_cursor,
                self.first_frame_pending,
            ) {
                drop(ComPtr::from_raw(resource_ptr));
                dupl.ReleaseFrame();
                return Ok(false);
            }

            let resource = ComPtr::from_raw(resource_ptr);
            let mut tex_ptr: *mut ID3D11Texture2D = ptr::null_mut();
            let hr = resource.QueryInterface(
                &IID_ID3D11Texture2D,
                &mut tex_ptr as *mut *mut ID3D11Texture2D as *mut *mut winapi::ctypes::c_void,
            );

            if hr >= 0 && !tex_ptr.is_null() {
                let tex = ComPtr::from_raw(tex_ptr);
                context.CopyResource(staging.as_raw() as *mut _, tex.as_raw() as *mut _);
            }

            dupl.ReleaseFrame();

            // Map the staging texture to CPU memory
            let mut mapped: D3D11_MAPPED_SUBRESOURCE = zeroed();
            let hr = context.Map(
                staging.as_raw() as *mut _,
                0,
                D3D11_MAP_READ,
                0,
                &mut mapped,
            );

            if hr >= 0 && !mapped.pData.is_null() {
                let row_pitch = mapped.RowPitch as usize;
                let w = self.width;
                let h = self.height;
                let need_len = w * h * 4;

                if buf.len() != need_len {
                    buf.resize(need_len, 0);
                }

                let src_ptr = mapped.pData as *const u8;
                let dst_ptr = buf.as_mut_ptr();

                if row_pitch == w * 4 {
                    // Contiguous memory copy
                    ptr::copy_nonoverlapping(src_ptr, dst_ptr, need_len);
                } else {
                    // Stride copy per row
                    let row_bytes = w * 4;
                    for y in 0..h {
                        let row_src = src_ptr.add(y * row_pitch);
                        let row_dst = dst_ptr.add(y * row_bytes);
                        ptr::copy_nonoverlapping(row_src, row_dst, row_bytes);
                    }
                }

                context.Unmap(staging.as_raw() as *mut _, 0);
                // A frame is being delivered; later pointer-only updates may now be dropped.
                self.first_frame_pending = false;
                return Ok(true);
            }

            Ok(false)
        }
    }
}

/// Whether an acquired frame carries no desktop update (`last_present_time == 0`, i.e. the
/// pointer moved but nothing was presented) and can therefore be dropped. Only safe to drop
/// when we are not compositing the cursor into the frame ourselves.
#[cfg(target_os = "windows")]
fn skip_cursor_only(last_present_time: i64, composite_cursor: bool, first_frame: bool) -> bool {
    last_present_time == 0 && !composite_cursor && !first_frame
}

/// Milliseconds left until `deadline`, saturating at 0. Feeds the next `AcquireNextFrame`
/// so retrying after a dropped cursor-only frame never extends the caller's timeout budget.
#[cfg(target_os = "windows")]
fn remaining_ms(deadline: std::time::Instant, now: std::time::Instant) -> u32 {
    deadline
        .saturating_duration_since(now)
        .as_millis()
        .min(u32::MAX as u128) as u32
}

/// How long to sleep while waiting out the re-init backoff: the time left until the next
/// attempt, never longer than the caller's own timeout (so a caller asking for a non-blocking
/// poll still gets one).
#[cfg(target_os = "windows")]
fn park_duration(
    last_attempt: Option<std::time::Instant>,
    now: std::time::Instant,
    timeout_ms: u32,
) -> std::time::Duration {
    let until_retry = last_attempt
        .map(|t| INIT_RETRY_INTERVAL.saturating_sub(now.saturating_duration_since(t)))
        .unwrap_or_default();
    until_retry.min(std::time::Duration::from_millis(timeout_ms as u64))
}

/// Whether a DXGI re-initialisation attempt is due, given the previous attempt.
#[cfg(target_os = "windows")]
fn retry_due(last_attempt: Option<std::time::Instant>, now: std::time::Instant) -> bool {
    match last_attempt {
        None => true,
        Some(t) => now.saturating_duration_since(t) >= INIT_RETRY_INTERVAL,
    }
}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn cursor_only_frames_are_skipped_unless_compositing() {
        // Pointer moved, nothing presented, we don't draw the cursor -> nothing to send.
        assert!(skip_cursor_only(0, false, false));
        // Same frame, but we composite the cursor: the image does change.
        assert!(!skip_cursor_only(0, true, false));
        // A real desktop update is never skipped.
        assert!(!skip_cursor_only(1234, false, false));
        assert!(!skip_cursor_only(1234, true, false));
        // The first frame after (re)init is always delivered, even with no present reported:
        // otherwise a stream starting on a motionless desktop would stay blank.
        assert!(!skip_cursor_only(0, false, true));
    }

    #[test]
    fn remaining_never_exceeds_budget_and_saturates() {
        let now = Instant::now();
        assert_eq!(remaining_ms(now + Duration::from_millis(100), now), 100);
        // Past deadline -> 0, not a wrapped huge timeout (that would block the loop for days).
        assert_eq!(remaining_ms(now, now + Duration::from_millis(50)), 0);
    }

    #[test]
    fn backoff_park_waits_but_never_past_the_callers_timeout() {
        let now = Instant::now();
        // Attempt just made: wait out the rest of the interval, capped by the caller's timeout.
        assert_eq!(
            park_duration(Some(now), now, 1000),
            INIT_RETRY_INTERVAL,
            "should wait out the full backoff when the caller can afford it"
        );
        assert_eq!(
            park_duration(Some(now), now, 100),
            Duration::from_millis(100),
            "must not sleep longer than the caller's own timeout"
        );
        // A non-blocking poll stays non-blocking.
        assert_eq!(park_duration(Some(now), now, 0), Duration::ZERO);
        // Nothing attempted yet (or the interval already elapsed): no reason to sleep.
        assert_eq!(park_duration(None, now, 1000), Duration::ZERO);
        assert_eq!(
            park_duration(Some(now), now + INIT_RETRY_INTERVAL, 1000),
            Duration::ZERO
        );
    }

    #[test]
    fn reinit_is_rate_limited() {
        let now = Instant::now();
        // First ever attempt always runs.
        assert!(retry_due(None, now));
        // A second attempt immediately after is refused (this is the per-frame re-init storm).
        assert!(!retry_due(Some(now), now));
        assert!(!retry_due(Some(now), now + INIT_RETRY_INTERVAL / 2));
        // Once the interval has elapsed, retry.
        assert!(retry_due(Some(now), now + INIT_RETRY_INTERVAL));
    }

    #[test]
    #[ignore]
    fn probe_all_outputs() {
        for id in 0..5 {
            let cap = DirectDxgiCapturer::new(id);
            if let Some(c) = cap {
                println!(
                    "Output {id}: init SUCCESS, geom={:?}, device={:?}",
                    c.geometry(),
                    c.device_ptr()
                );
            } else {
                println!("Output {id}: DXGI duplication unavailable in this session (will use GDI/CPU fallback)");
            }
        }
    }
}
