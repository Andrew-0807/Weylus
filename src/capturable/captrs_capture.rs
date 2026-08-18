use crate::capturable::{Capturable, Recorder};
use captrs::Capturer;
use std::boxed::Box;
use std::error::Error;
use winapi::shared::windef::RECT;

use super::Geometry;

#[derive(Clone)]
pub struct CaptrsCapturable {
    id: u8,
    name: String,
    screen: RECT,
    virtual_screen: RECT,
}

impl CaptrsCapturable {
    pub fn new(id: u8, name: String, screen: RECT, virtual_screen: RECT) -> CaptrsCapturable {
        CaptrsCapturable {
            id,
            name,
            screen,
            virtual_screen,
        }
    }
}

impl Capturable for CaptrsCapturable {
    fn name(&self) -> String {
        format!("Desktop {} (captrs)", self.name)
    }
    fn before_input(&mut self) -> Result<(), Box<dyn Error>> {
        Ok(())
    }
    fn recorder(&self, capture_cursor: bool) -> Result<Box<dyn Recorder>, Box<dyn Error>> {
        Ok(Box::new(CaptrsRecorder::new(
            self.id,
            capture_cursor,
            self.screen,
        )))
    }
    fn geometry(&self) -> Result<Geometry, Box<dyn Error>> {
        let win_ctx = crate::capturable::win_ctx::WinCtx::new();
        let outputs = win_ctx.get_outputs();
        let virtual_screen = win_ctx.get_union_rect();
        let screen = if let Some(desc) = outputs.get(self.id as usize) {
            desc.DesktopCoordinates
        } else {
            self.screen
        };

        Ok(Geometry::VirtualScreen(
            screen.left - virtual_screen.left,
            screen.top - virtual_screen.top,
            (screen.right - screen.left) as u32,
            (screen.bottom - screen.top) as u32,
            screen.left,
            screen.top,
        ))
    }
}

#[derive(Debug)]
pub struct CaptrsError(String);

impl std::fmt::Display for CaptrsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self(s) = self;
        write!(f, "{}", s)
    }
}

impl Error for CaptrsError {}

pub struct CaptrsRecorder {
    id: u8,
    screen: RECT,
    capture_cursor: bool,
    direct: Option<crate::capturable::direct_dxgi::DirectDxgiCapturer>,
    capturer: Option<Capturer>,
    gdi_fallback: GdiRecorder,
    // Owned copy of the captured frame handed to the encoder. We never expose captrs's
    // internal buffer directly: the previous code created a `&mut [u8]` aliasing the
    // `&[Bgr8]` we still held (a data race / UB) and `transmute`d the slice to launder its
    // length and lifetime. Copying into our own buffer makes the borrow, length and
    // cursor-compositing all sound. It also lets us resend the last frame when DXGI reports
    // no update (see `capture`).
    buf: Vec<u8>,
    // Dimensions of the frame currently in `buf`, once we've captured at least one. Lets us
    // resend it when DXGI Desktop Duplication returns WAIT_TIMEOUT (a static desktop — the
    // common case for a secondary/virtual monitor).
    last_dims: Option<(usize, usize)>,
}

impl CaptrsRecorder {
    pub fn new(id: u8, capture_cursor: bool, screen: RECT) -> CaptrsRecorder {
        let direct = crate::capturable::direct_dxgi::DirectDxgiCapturer::new(id);
        let capturer = if direct.is_none() {
            Capturer::new(id.into()).ok()
        } else {
            None
        };
        CaptrsRecorder {
            id,
            screen,
            capture_cursor,
            direct,
            capturer,
            gdi_fallback: GdiRecorder::new(screen, capture_cursor),
            buf: Vec::new(),
            last_dims: None,
        }
    }
}

impl Recorder for CaptrsRecorder {
    fn capture_changed(
        &mut self,
        timeout: std::time::Duration,
    ) -> Result<Option<crate::video::PixelProvider<'_>>, Box<dyn Error>> {
        let timeout_ms = timeout.as_millis().min(u32::MAX as u128) as u32;
        // Event-driven path: DXGI duplication blocks up to timeout_ms for a real change.
        if let Some(ref mut direct) = self.direct {
            match direct.capture_frame(&mut self.buf, timeout_ms) {
                Ok(true) => {
                    let (w, h) = direct.geometry();
                    if self.capture_cursor {
                        let win_ctx = crate::capturable::win_ctx::WinCtx::new();
                        let screen = if let Some(desc) = win_ctx.get_outputs().get(self.id as usize)
                        {
                            desc.DesktopCoordinates
                        } else {
                            self.screen
                        };
                        draw_windows_cursor(&mut self.buf, w, h, screen);
                    }
                    self.last_dims = Some((w, h));
                    return Ok(Some(crate::video::PixelProvider::BGR0(w, h, &self.buf)));
                }
                // Nothing changed within the timeout: tell the caller to skip encoding.
                Ok(false) => return Ok(None),
                // Access lost / mode change: fall back to the poll capture below.
                Err(_) => {}
            }
        }
        // No DXGI (or it just lost access): the fallback recorders have no change signal,
        // so they always yield a frame.
        self.capture().map(Some)
    }

    fn d3d11_device(&self) -> *mut std::ffi::c_void {
        self.direct
            .as_ref()
            .map(|d| d.device_ptr())
            .unwrap_or(std::ptr::null_mut())
    }

    fn native_size(&self) -> Option<(usize, usize)> {
        self.direct.as_ref().map(|d| d.geometry())
    }

    fn capture_gpu(
        &mut self,
        timeout: std::time::Duration,
    ) -> Result<Option<super::GpuFrame>, Box<dyn Error>> {
        let timeout_ms = timeout.as_millis().min(u32::MAX as u128) as u32;
        let draw_cursor = self.capture_cursor;
        let direct = match self.direct.as_mut() {
            Some(d) => d,
            None => return Ok(None),
        };
        match direct.capture_texture(timeout_ms, draw_cursor) {
            Ok(Some(texture)) => {
                let (width, height) = direct.geometry();
                Ok(Some(super::GpuFrame {
                    texture,
                    subresource: 0,
                    width,
                    height,
                }))
            }
            Ok(None) => Ok(None),
            Err(()) => Err(Box::new(CaptrsError("DXGI zero-copy capture lost".into()))),
        }
    }

    fn capture(&mut self) -> Result<crate::video::PixelProvider<'_>, Box<dyn Error>> {
        // Poll path (0 ms): resends the last frame when nothing changed. Only reached via the
        // fallback recorders now; the hot path uses `capture_changed`.
        if let Some(ref mut direct) = self.direct {
            match direct.capture_frame(&mut self.buf, 0) {
                Ok(true) => {
                    let (w, h) = direct.geometry();
                    if self.capture_cursor {
                        let win_ctx = crate::capturable::win_ctx::WinCtx::new();
                        let screen = if let Some(desc) = win_ctx.get_outputs().get(self.id as usize)
                        {
                            desc.DesktopCoordinates
                        } else {
                            self.screen
                        };
                        draw_windows_cursor(&mut self.buf, w, h, screen);
                    }
                    self.last_dims = Some((w, h));
                    return Ok(crate::video::PixelProvider::BGR0(w, h, &self.buf));
                }
                Ok(false) => {
                    // No new frame update in 0ms (static desktop). Resend last valid frame instantly.
                    if let Some((w, h)) = self.last_dims {
                        if self.buf.len() == w * h * 4 {
                            return Ok(crate::video::PixelProvider::BGR0(w, h, &self.buf));
                        }
                    }
                }
                Err(_) => {
                    // Access lost or mode change, fallback below
                }
            }
        }

        if let Some(ref mut capturer) = self.capturer {
            if capturer.capture_store_frame().is_ok() {
                if let Some(frame_slice) = capturer.get_stored_frame() {
                    let (w, h) = capturer.geometry();
                    let (w, h) = (w as usize, h as usize);
                    let px_count = frame_slice.len();
                    if px_count > 0 && w.checked_mul(h) == Some(px_count) {
                        let need = px_count * 4;
                        if self.buf.len() != need {
                            self.buf.resize(need, 0);
                        }
                        let src = unsafe {
                            std::slice::from_raw_parts(frame_slice.as_ptr() as *const u8, need)
                        };
                        self.buf.copy_from_slice(src);
                        if self.capture_cursor {
                            let win_ctx = crate::capturable::win_ctx::WinCtx::new();
                            let screen =
                                if let Some(desc) = win_ctx.get_outputs().get(self.id as usize) {
                                    desc.DesktopCoordinates
                                } else {
                                    self.screen
                                };
                            draw_windows_cursor(&mut self.buf, w, h, screen);
                        }
                        self.last_dims = Some((w, h));
                        return Ok(crate::video::PixelProvider::BGR0(w, h, &self.buf));
                    }
                }
            }

            if let Some((w, h)) = self.last_dims {
                if self.buf.len() == w * h * 4 {
                    return Ok(crate::video::PixelProvider::BGR0(w, h, &self.buf));
                }
            }
        }

        // Final fallback: GDI (primary desktop only)
        self.gdi_fallback.capture()
    }
}

#[cfg(target_os = "windows")]
pub fn enable_dpi_awareness() {
    use winapi::um::winuser::SetProcessDPIAware;
    unsafe {
        use winapi::um::libloaderapi::{GetProcAddress, LoadLibraryA};
        let user32 = LoadLibraryA(b"user32.dll\0".as_ptr() as *const _);
        if !user32.is_null() {
            let set_dpi_ctx = GetProcAddress(
                user32,
                b"SetProcessDpiAwarenessContext\0".as_ptr() as *const _,
            );
            if !set_dpi_ctx.is_null() {
                let set_dpi_ctx: extern "system" fn(isize) -> i32 =
                    std::mem::transmute(set_dpi_ctx);
                // DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2 = -4
                if set_dpi_ctx(-4) != 0 {
                    return;
                }
            }
        }
        SetProcessDPIAware();
    }
}

#[cfg(target_os = "windows")]
fn draw_windows_cursor(buf: &mut [u8], width: usize, height: usize, screen: RECT) {
    use winapi::um::wingdi::{
        CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, BITMAPINFO,
        BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
    };
    use winapi::um::winuser::{
        DrawIconEx, GetCursorInfo, GetIconInfo, GetPhysicalCursorPos, CURSORINFO, CURSOR_SHOWING,
        ICONINFO,
    };
    const DI_NORMAL: u32 = 0x0003;

    unsafe {
        let mut cursor_info: CURSORINFO = std::mem::zeroed();
        cursor_info.cbSize = std::mem::size_of::<CURSORINFO>() as u32;
        if GetCursorInfo(&mut cursor_info) == 0 || (cursor_info.flags & CURSOR_SHOWING) == 0 {
            return;
        }

        if cursor_info.hCursor.is_null() {
            return;
        }

        let mut pt = cursor_info.ptScreenPos;
        if GetPhysicalCursorPos(&mut pt) == 0 {
            pt = cursor_info.ptScreenPos;
        }

        // Fast path: if cursor is outside this monitor's bounds, skip cursor rendering entirely
        const CURSOR_SIZE: i32 = 128;
        if pt.x < screen.left - CURSOR_SIZE
            || pt.x > screen.right + CURSOR_SIZE
            || pt.y < screen.top - CURSOR_SIZE
            || pt.y > screen.bottom + CURSOR_SIZE
        {
            return;
        }

        let mut hotspot_x = 0i32;
        let mut hotspot_y = 0i32;
        let mut icon_info: ICONINFO = std::mem::zeroed();
        if GetIconInfo(cursor_info.hCursor, &mut icon_info) != 0 {
            hotspot_x = icon_info.xHotspot as i32;
            hotspot_y = icon_info.yHotspot as i32;
            if !icon_info.hbmMask.is_null() {
                DeleteObject(icon_info.hbmMask as _);
            }
            if !icon_info.hbmColor.is_null() {
                DeleteObject(icon_info.hbmColor as _);
            }
        }

        let logical_w = (screen.right - screen.left).max(1) as f64;
        let logical_h = (screen.bottom - screen.top).max(1) as f64;

        let scale_x = width as f64 / logical_w;
        let scale_y = height as f64 / logical_h;

        let norm_x = (pt.x - screen.left) as f64 * scale_x;
        let norm_y = (pt.y - screen.top) as f64 * scale_y;

        let rel_x = (norm_x - (hotspot_x as f64 * scale_x)) as i32;
        let rel_y = (norm_y - (hotspot_y as f64 * scale_y)) as i32;

        if rel_x + CURSOR_SIZE <= 0
            || rel_x >= width as i32
            || rel_y + CURSOR_SIZE <= 0
            || rel_y >= height as i32
        {
            return;
        }

        let hdc_mem = CreateCompatibleDC(std::ptr::null_mut());
        if hdc_mem.is_null() {
            return;
        }

        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = CURSOR_SIZE;
        bmi.bmiHeader.biHeight = -CURSOR_SIZE;
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB;

        let mut bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
        let hbmp = CreateDIBSection(
            hdc_mem,
            &bmi,
            DIB_RGB_COLORS,
            &mut bits_ptr,
            std::ptr::null_mut(),
            0,
        );

        if !hbmp.is_null() && !bits_ptr.is_null() {
            let old_bmp = SelectObject(hdc_mem, hbmp as _);
            std::ptr::write_bytes(bits_ptr, 0, (CURSOR_SIZE * CURSOR_SIZE * 4) as usize);

            if DrawIconEx(
                hdc_mem,
                0,
                0,
                cursor_info.hCursor,
                0,
                0,
                0,
                std::ptr::null_mut(),
                DI_NORMAL,
            ) != 0
            {
                let cursor_pixels = std::slice::from_raw_parts(
                    bits_ptr as *const u8,
                    (CURSOR_SIZE * CURSOR_SIZE * 4) as usize,
                );

                for cy in 0..CURSOR_SIZE {
                    let py = rel_y + cy;
                    if py < 0 || py >= height as i32 {
                        continue;
                    }
                    let py = py as usize;

                    for cx in 0..CURSOR_SIZE {
                        let px = rel_x + cx;
                        if px < 0 || px >= width as i32 {
                            continue;
                        }
                        let px = px as usize;

                        let c_off = ((cy * CURSOR_SIZE + cx) * 4) as usize;
                        let r = cursor_pixels[c_off];
                        let g = cursor_pixels[c_off + 1];
                        let b = cursor_pixels[c_off + 2];
                        let mut alpha = cursor_pixels[c_off + 3];

                        if alpha == 0 {
                            if r != 0 || g != 0 || b != 0 {
                                alpha = 255;
                            } else {
                                continue;
                            }
                        }

                        let b_off = (py * width + px) * 4;
                        if b_off + 3 < buf.len() {
                            if alpha == 255 {
                                buf[b_off] = r;
                                buf[b_off + 1] = g;
                                buf[b_off + 2] = b;
                            } else {
                                let a = alpha as u32;
                                let inv_a = 255 - a;
                                buf[b_off] =
                                    ((r as u32 * a + buf[b_off] as u32 * inv_a) / 255) as u8;
                                buf[b_off + 1] =
                                    ((g as u32 * a + buf[b_off + 1] as u32 * inv_a) / 255) as u8;
                                buf[b_off + 2] =
                                    ((b as u32 * a + buf[b_off + 2] as u32 * inv_a) / 255) as u8;
                            }
                        }
                    }
                }
            }

            SelectObject(hdc_mem, old_bmp);
            DeleteObject(hbmp as _);
        }
        DeleteDC(hdc_mem);
    }
}

pub struct GdiRecorder {
    screen: RECT,
    capture_cursor: bool,
    buf: Vec<u8>,
}

impl GdiRecorder {
    pub fn new(screen: RECT, capture_cursor: bool) -> GdiRecorder {
        let w = (screen.right - screen.left).max(1) as usize;
        let h = (screen.bottom - screen.top).max(1) as usize;
        GdiRecorder {
            screen,
            capture_cursor,
            buf: vec![0u8; w * h * 4],
        }
    }
}

impl Recorder for GdiRecorder {
    fn capture(&mut self) -> Result<crate::video::PixelProvider<'_>, Box<dyn Error>> {
        use winapi::um::wingdi::{
            BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits,
            SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, SRCCOPY,
        };
        use winapi::um::winuser::{GetDC, ReleaseDC};

        unsafe {
            let hdc_screen = GetDC(std::ptr::null_mut());
            if hdc_screen.is_null() {
                return Err(Box::new(CaptrsError("GetDC failed".into())));
            }
            let width = (self.screen.right - self.screen.left).max(1);
            let height = (self.screen.bottom - self.screen.top).max(1);

            let total_bytes = (width * height * 4) as usize;
            if self.buf.len() != total_bytes {
                self.buf.resize(total_bytes, 0);
            }

            let hdc_mem = CreateCompatibleDC(hdc_screen);
            let hbmp = CreateCompatibleBitmap(hdc_screen, width, height);
            let old_bmp = SelectObject(hdc_mem, hbmp as _);

            BitBlt(
                hdc_mem,
                0,
                0,
                width,
                height,
                hdc_screen,
                self.screen.left,
                self.screen.top,
                SRCCOPY,
            );

            let mut bmi: BITMAPINFO = std::mem::zeroed();
            bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bmi.bmiHeader.biWidth = width;
            bmi.bmiHeader.biHeight = -height;
            bmi.bmiHeader.biPlanes = 1;
            bmi.bmiHeader.biBitCount = 32;
            bmi.bmiHeader.biCompression = BI_RGB;

            GetDIBits(
                hdc_mem,
                hbmp,
                0,
                height as u32,
                self.buf.as_mut_ptr() as *mut _,
                &mut bmi,
                DIB_RGB_COLORS,
            );

            SelectObject(hdc_mem, old_bmp);
            DeleteObject(hbmp as _);
            DeleteDC(hdc_mem);
            ReleaseDC(std::ptr::null_mut(), hdc_screen);

            if self.capture_cursor {
                draw_windows_cursor(&mut self.buf, width as usize, height as usize, self.screen);
            }

            Ok(crate::video::PixelProvider::BGR0(
                width as usize,
                height as usize,
                self.buf.as_slice(),
            ))
        }
    }
}
