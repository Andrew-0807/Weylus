use std::boxed::Box;
use std::error::Error;
#[allow(unused_imports)]
use tracing::warn;

#[cfg(target_os = "windows")]
pub mod captrs_capture;
#[cfg(target_os = "windows")]
pub mod direct_dxgi;
#[cfg(target_os = "windows")]
pub mod gpu_cursor;
#[cfg(target_os = "linux")]
pub mod portal;
#[cfg(target_os = "windows")]
pub mod win_ctx;
/// A GPU-resident captured frame for the zero-copy encode path (Windows DXGI + NVENC). Carries a
/// raw `ID3D11Texture2D*` valid until the next `capture_gpu` call on the same recorder.
pub struct GpuFrame {
    pub texture: *mut std::ffi::c_void,
    pub subresource: i32,
    pub width: usize,
    pub height: usize,
}

pub trait Recorder {
    fn capture(&mut self) -> Result<crate::video::PixelProvider<'_>, Box<dyn Error>>;

    /// Block up to `timeout` for the source to produce a *new* frame.
    /// `Ok(Some(frame))` — a new frame is ready. `Ok(None)` — timed out with no change, so
    /// the caller should skip encoding entirely (the CPU/bandwidth win on a static screen).
    /// Default: sources without a change/event signal fall back to `capture()`, which always
    /// yields a frame, preserving the legacy poll behavior.
    fn capture_changed(
        &mut self,
        _timeout: std::time::Duration,
    ) -> Result<Option<crate::video::PixelProvider<'_>>, Box<dyn Error>> {
        self.capture().map(Some)
    }

    /// D3D11 device the zero-copy encoder must share (so nvenc can copy our textures), or null if
    /// this recorder has no GPU path. Default: none.
    fn d3d11_device(&self) -> *mut std::ffi::c_void {
        std::ptr::null_mut()
    }

    /// Native capture size before any scaling, if known up front. Used to decide zero-copy
    /// eligibility (nvenc can't scale, so the GPU path only applies when no downscale is needed).
    fn native_size(&self) -> Option<(usize, usize)> {
        None
    }

    /// Zero-copy capture: block up to `timeout` and, on a new frame, return a GPU texture handle.
    /// `Ok(None)` = no change within the timeout. Default: no GPU path.
    fn capture_gpu(
        &mut self,
        _timeout: std::time::Duration,
    ) -> Result<Option<GpuFrame>, Box<dyn Error>> {
        Ok(None)
    }

    /// Linux: the recorder's own GStreamer pipeline captures *and* encodes (frames stay on the
    /// GPU). Blocks up to `timeout`; `Ok(None)` = no new frame. `params` changing rebuilds it.
    #[cfg(target_os = "linux")]
    fn capture_encoded(
        &mut self,
        _timeout: std::time::Duration,
        _params: &crate::video::EncodeParams,
    ) -> Result<Option<crate::video::EncodedFrame>, Box<dyn Error>> {
        Err("this source cannot encode".into())
    }

    /// Linux: ask the encoder for an IDR, e.g. when a fresh fMP4 stream must start.
    #[cfg(target_os = "linux")]
    fn request_keyframe(&mut self) {}
}

pub trait BoxCloneCapturable {
    fn box_clone(&self) -> Box<dyn Capturable>;
}

impl<T> BoxCloneCapturable for T
where
    T: Clone + Capturable + 'static,
{
    fn box_clone(&self) -> Box<dyn Capturable> {
        Box::new(self.clone())
    }
}
/// Relative: x, y, width, height of the Capturable as floats relative to the absolute size of the
/// screen. For example x=0.5, y=0.0, width=0.5, height=1.0 means the right half of the screen.
/// VirtualScreen: offset_x, offset_y, width, height for a capturable using a virtual screen. (Windows)
pub enum Geometry {
    Relative(f64, f64, f64, f64),
    #[cfg(target_os = "windows")]
    VirtualScreen(i32, i32, u32, u32, i32, i32),
}

pub trait Capturable: Send + BoxCloneCapturable {
    /// Name of the Capturable, for example the window title, if it is a window.
    fn name(&self) -> String;

    /// Return Geometry of the Capturable.
    fn geometry(&self) -> Result<Geometry, Box<dyn Error>>;

    /// Callback that is called right before input is simulated.
    /// Useful to focus the window on input.
    fn before_input(&mut self) -> Result<(), Box<dyn Error>>;

    /// Return a Recorder that can record the current capturable.
    fn recorder(&self, capture_cursor: bool) -> Result<Box<dyn Recorder>, Box<dyn Error>>;
}

impl Clone for Box<dyn Capturable> {
    fn clone(&self) -> Self {
        self.box_clone()
    }
}

pub fn get_capturables() -> Vec<Box<dyn Capturable>> {
    let mut capturables: Vec<Box<dyn Capturable>> = vec![];

    #[cfg(target_os = "windows")]
    {
        use crate::capturable::captrs_capture::CaptrsCapturable;
        use crate::capturable::win_ctx::WinCtx;
        let winctx = WinCtx::new();
        for (i, o) in winctx.get_outputs().iter().enumerate() {
            let is_virtual = crate::virtual_display::is_virtual_monitor(&o.DeviceName);
            let raw_name = String::from_utf16_lossy(o.DeviceName.as_ref())
                .trim_matches('\0')
                .trim()
                .to_string();
            let name = if is_virtual {
                format!("{raw_name} [Virtual Display]")
            } else {
                raw_name
            };
            let captr = CaptrsCapturable::new(
                i as u8,
                name,
                o.DesktopCoordinates,
                winctx.get_union_rect().clone(),
            );
            capturables.push(Box::new(captr));
        }
    }

    #[cfg(target_os = "linux")]
    {
        capturables.push(Box::new(portal::PortalCapturable::new()));
        if crate::virtual_display::is_enabled() {
            capturables.push(Box::new(portal::PortalCapturable::for_output(
                crate::virtual_display::HYPR_VIRTUAL_OUTPUT,
            )));
        }
    }

    capturables
}
