use std::os::raw::{c_char, c_int, c_uchar, c_void};
use std::time::Instant;

use tracing::{info, warn};

use crate::cerror::CError;

extern "C" {
    fn init_video_encoder(
        rust_ctx: *mut c_void,
        width_in: c_int,
        height_in: c_int,
        width_out: c_int,
        height_out: c_int,
        try_vaapi: c_int,
        try_nvenc: c_int,
        try_videotoolbox: c_int,
        try_mediafoundation: c_int,
        usb_link: c_int,
        hevc: c_int,
        d3d11_device: *mut c_void,
    ) -> *mut c_void;
    fn open_video(handle: *mut c_void, err: *mut CError);
    fn video_encoder_name(handle: *mut c_void) -> *const c_char;
    fn destroy_video_encoder(handle: *mut c_void);
    fn encode_video_frame(handle: *mut c_void, micros: c_int, err: *mut CError);

    fn fill_rgb(ctx: *mut c_void, data: *const u8, err: *mut CError);
    fn fill_rgb0(ctx: *mut c_void, data: *const u8, err: *mut CError);
    fn fill_bgr0(ctx: *mut c_void, data: *const u8, stride: c_int, err: *mut CError);
}

// Zero-copy GPU path (Windows/NVENC only). `fill_d3d11` copies a capturer-owned GPU texture into
// an nvenc D3D11 pool frame; `video_encoder_is_zero_copy` reports whether that path engaged.
#[cfg(target_os = "windows")]
extern "C" {
    fn fill_d3d11(
        ctx: *mut c_void,
        src_texture: *mut c_void,
        src_subresource: c_int,
        err: *mut CError,
    );
    fn video_encoder_is_zero_copy(handle: *mut c_void) -> c_int;
}

// Spike harness for docs/gpu-zero-copy-plan.md — probes whether this ffmpeg can feed a
// GPU-resident D3D11 texture straight to h264_nvenc (sw_format BGRA = pure zero-copy) or
// only NV12 (needs GPU CSC first). Run with:
//   cargo test --lib -- --ignored --nocapture d3d11_nvenc_spike
#[cfg(all(test, target_os = "windows"))]
mod d3d11_spike {
    use std::os::raw::{c_char, c_int};

    extern "C" {
        fn spike_d3d11_nvenc(use_nv12: c_int, out: *mut c_char, out_len: c_int) -> c_int;
    }

    fn run(use_nv12: bool) -> (i32, String) {
        let mut buf = vec![0u8; 512];
        let rc = unsafe {
            spike_d3d11_nvenc(
                use_nv12 as c_int,
                buf.as_mut_ptr() as *mut c_char,
                buf.len() as c_int,
            )
        };
        let s = unsafe { std::ffi::CStr::from_ptr(buf.as_ptr() as *const c_char) }
            .to_string_lossy()
            .into_owned();
        (rc, s)
    }

    #[test]
    #[ignore]
    fn d3d11_nvenc_spike() {
        let (rc_bgra, s_bgra) = run(false);
        println!("SPIKE BGRA: rc={rc_bgra} :: {s_bgra}");
        let (rc_nv12, s_nv12) = run(true);
        println!("SPIKE NV12: rc={rc_nv12} :: {s_nv12}");
    }
}

// this is used as callback in lib/encode_video.c via ffmpegs AVIOContext
#[no_mangle]
fn write_video_packet(video_encoder: *mut c_void, buf: *const c_uchar, buf_size: c_int) -> c_int {
    let video_encoder = unsafe { (video_encoder as *mut VideoEncoder).as_mut().unwrap() };
    (video_encoder.write_data)(unsafe {
        std::slice::from_raw_parts(buf as *const u8, buf_size as usize)
    });
    0
}

pub enum PixelProvider<'a> {
    // 8 bits per color
    RGB(usize, usize, &'a [u8]),
    RGB0(usize, usize, &'a [u8]),
    BGR0(usize, usize, &'a [u8]),
    // width, height, stride
    BGR0S(usize, usize, usize, &'a [u8]),
}

impl<'a> PixelProvider<'a> {
    pub fn size(&self) -> (usize, usize) {
        match self {
            PixelProvider::RGB(w, h, _) => (*w, *h),
            PixelProvider::RGB0(w, h, _) => (*w, *h),
            PixelProvider::BGR0(w, h, _) => (*w, *h),
            PixelProvider::BGR0S(w, h, _, _) => (*w, *h),
        }
    }
}

#[derive(Clone, Copy)]
pub struct EncoderOptions {
    pub try_vaapi: bool,
    pub try_nvenc: bool,
    pub try_videotoolbox: bool,
    pub try_mediafoundation: bool,
    /// Calibration knob (BUILD-SPEC D5): the transport is a fat, reliable USB link,
    /// not lossy Wi-Fi. When set, the encoder is tuned for consistent, low-latency,
    /// high-bitrate output (steady quality) instead of biasing for a lossy link.
    /// Default `false` keeps the historical Wi-Fi-friendly tuning.
    pub usb_link: bool,
    /// Encode HEVC (H.265) instead of H.264 on the NVENC path. Set per-session from the
    /// client's negotiated codec (native MediaCodec client → true; browser/WebView → false).
    /// Only the NVENC path honors it; other encoders stay H.264.
    pub hevc: bool,
}

pub struct VideoEncoder {
    handle: *mut c_void,
    width_in: usize,
    height_in: usize,
    width_out: usize,
    height_out: usize,
    write_data: Box<dyn FnMut(&[u8])>,
    start_time: Instant,
}

impl VideoEncoder {
    /// `d3d11_device` must be null (CPU path) or a live `ID3D11Device` that outlives the
    /// encoder — it is handed to ffmpeg, which dereferences it. Every caller gets it from the
    /// recorder that owns the device, so the pointer is not a caller-chosen value; the encoder
    /// is otherwise entirely safe to construct, which is why this is not an `unsafe fn`.
    #[allow(clippy::not_unsafe_ptr_arg_deref)]
    pub fn new(
        width_in: usize,
        height_in: usize,
        width_out: usize,
        height_out: usize,
        mut write_data: impl FnMut(&[u8]) + 'static,
        options: EncoderOptions,
        d3d11_device: *mut c_void,
    ) -> Result<Box<Self>, CError> {
        let mut video_encoder = Box::new(Self {
            handle: std::ptr::null_mut(),
            width_in,
            height_in,
            width_out,
            height_out,
            write_data: Box::new(move |data| write_data(data)),
            start_time: Instant::now(),
        });
        let handle = unsafe {
            init_video_encoder(
                video_encoder.as_mut() as *mut _ as *mut c_void,
                width_in as c_int,
                height_in as c_int,
                width_out as c_int,
                height_out as c_int,
                options.try_vaapi.into(),
                options.try_nvenc.into(),
                options.try_videotoolbox.into(),
                options.try_mediafoundation.into(),
                options.usb_link.into(),
                options.hevc.into(),
                d3d11_device,
            )
        };
        video_encoder.handle = handle;

        let mut err = CError::new();
        unsafe { open_video(video_encoder.handle, &mut err) };
        if err.is_err() {
            return Err(err);
        }
        // Which encoder actually opened decides whether encoding costs a few percent of a core
        // or several cores: a silent fallback from h264_nvenc to libx264 was previously
        // invisible at runtime. Logged once per encoder, not per frame.
        info!(
            "Video encoder opened: {} ({}x{} -> {}x{})",
            video_encoder.encoder_name(),
            width_in,
            height_in,
            width_out,
            height_out
        );
        Ok(video_encoder)
    }

    pub fn encode(&mut self, pixel_provider: PixelProvider) {
        let mut err = CError::new();
        match pixel_provider {
            PixelProvider::BGR0(w, _, bgr0) => unsafe {
                fill_bgr0(self.handle, bgr0.as_ptr(), (w * 4) as c_int, &mut err);
            },
            PixelProvider::BGR0S(_, _, stride, bgr0) => unsafe {
                fill_bgr0(self.handle, bgr0.as_ptr(), stride as c_int, &mut err);
            },
            PixelProvider::RGB(_, _, rgb) => unsafe {
                fill_rgb(self.handle, rgb.as_ptr(), &mut err);
            },
            PixelProvider::RGB0(_, _, rgb) => unsafe {
                fill_rgb0(self.handle, rgb.as_ptr(), &mut err);
            },
        }
        if err.is_err() {
            warn!("Failed to fill video frame: {}", err);
            return;
        }
        unsafe {
            encode_video_frame(
                self.handle,
                (Instant::now() - self.start_time).as_millis() as c_int,
                &mut err,
            );
        }
        if err.is_err() {
            warn!("Failed to encode video frame: {}", err);
            return;
        }
    }

    /// Zero-copy encode: hand nvenc a capturer-owned GPU texture (same D3D11 device the encoder
    /// was created with). No CPU colour conversion, no system-memory copy. Windows/NVENC only.
    ///
    /// `texture` must be a live `ID3D11Texture2D` on that same device; it comes from the
    /// capturer's current acquired frame, which is held until the next acquire.
    #[cfg(target_os = "windows")]
    #[allow(clippy::not_unsafe_ptr_arg_deref)]
    pub fn encode_d3d11(&mut self, texture: *mut c_void, subresource: i32) {
        let mut err = CError::new();
        unsafe { fill_d3d11(self.handle, texture, subresource as c_int, &mut err) };
        if err.is_err() {
            warn!("Failed to fill D3D11 video frame: {}", err);
            return;
        }
        unsafe {
            encode_video_frame(
                self.handle,
                (Instant::now() - self.start_time).as_millis() as c_int,
                &mut err,
            );
        }
        if err.is_err() {
            warn!("Failed to encode D3D11 video frame: {}", err);
        }
    }

    /// Whether the zero-copy D3D11 path actually engaged (vs. the CPU/NV12 fallback).
    #[cfg(target_os = "windows")]
    pub fn is_zero_copy(&self) -> bool {
        !self.handle.is_null() && unsafe { video_encoder_is_zero_copy(self.handle) } != 0
    }

    pub fn check_size(
        &self,
        width_in: usize,
        height_in: usize,
        width_out: usize,
        height_out: usize,
    ) -> bool {
        (self.width_in == width_in)
            && (self.height_in == height_in)
            && (self.width_out == width_out)
            && (self.height_out == height_out)
    }

    /// Name of the encoder actually opened ("h264_nvenc", "hevc_nvenc", "libx264", ...).
    /// Confirms whether hardware encode engaged rather than silently falling back to software.
    pub fn encoder_name(&self) -> String {
        if self.handle.is_null() {
            return "none".to_string();
        }
        unsafe {
            let ptr = video_encoder_name(self.handle);
            if ptr.is_null() {
                return "none".to_string();
            }
            std::ffi::CStr::from_ptr(ptr).to_string_lossy().into_owned()
        }
    }
}

impl Drop for VideoEncoder {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe { destroy_video_encoder(self.handle) }
        }
    }
}

#[cfg(all(test, target_os = "windows"))]
mod nvenc_tests {
    use super::*;

    // Needs a real NVIDIA GPU + driver, so #[ignore] by default. Run with:
    //   cargo test --lib -- --ignored --nocapture nvenc
    // Confirms hardware encode actually engages (the silent fallback to software libx264 was
    // the root cause of the black-screen/jitter instability) and that HEVC (H.265) opens.
    fn open(hevc: bool) -> String {
        let opts = EncoderOptions {
            try_vaapi: false,
            try_nvenc: true,
            try_videotoolbox: false,
            try_mediafoundation: false,
            usb_link: true,
            hevc,
        };
        let enc = VideoEncoder::new(1920, 1080, 1920, 1080, |_| {}, opts, std::ptr::null_mut())
            .expect("encoder failed to open");
        enc.encoder_name()
    }

    /// End-to-end check of the production zero-copy path: real capturer, its D3D11 device, real
    /// encoder, real captured texture. The standalone spike harness (`d3d11_nvenc_spike`) fails
    /// with EINVAL on this ffmpeg build, and this decides whether that matters — if zero-copy
    /// does not engage in production, every frame pays a full CPU BGRA->NV12 conversion plus an
    /// 8 MB memcpy, which is the largest remaining CPU cost in the pipeline.
    #[test]
    #[ignore]
    fn zero_copy_d3d11_path_engages() {
        use crate::capturable::direct_dxgi::DirectDxgiCapturer;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let mut cap = match DirectDxgiCapturer::new(0) {
            Some(c) => c,
            None => {
                println!("SKIP: DXGI duplication unavailable on output 0");
                return;
            }
        };
        let (w, h) = cap.geometry();
        let device = cap.device_ptr();
        assert!(!device.is_null(), "capturer exposed no D3D11 device");

        let bytes = Arc::new(AtomicUsize::new(0));
        let sink = bytes.clone();
        let opts = EncoderOptions {
            try_vaapi: false,
            try_nvenc: true,
            try_videotoolbox: false,
            try_mediafoundation: false,
            usb_link: true,
            hevc: false,
        };
        let mut enc = VideoEncoder::new(
            w,
            h,
            w,
            h,
            move |d| {
                sink.fetch_add(d.len(), Ordering::Relaxed);
            },
            opts,
            device,
        )
        .expect("zero-copy encoder failed to open");

        println!(
            "zero-copy encoder: {} is_zero_copy={} {w}x{h}",
            enc.encoder_name(),
            enc.is_zero_copy()
        );
        assert!(
            enc.is_zero_copy(),
            "zero-copy did not engage; production falls back to the CPU convert+copy path"
        );

        // The first acquire after init always yields a frame (first_frame_pending), so this
        // does not depend on something moving on screen while the test runs.
        let mut encoded = 0;
        for _ in 0..10 {
            if let Ok(Some(tex)) = cap.capture_texture(200, false) {
                enc.encode_d3d11(tex, 0);
                encoded += 1;
            }
        }
        println!(
            "frames encoded: {encoded}, bytes out: {}",
            bytes.load(Ordering::Relaxed)
        );
        assert!(
            encoded > 0,
            "no frame was captured within the timeout budget"
        );
        assert!(
            bytes.load(Ordering::Relaxed) > 0,
            "zero-copy encode produced no output bytes"
        );
    }

    #[test]
    #[ignore]
    fn nvenc_h264_engages() {
        let name = open(false);
        println!("H.264 encoder opened: {name}");
        assert_eq!(name, "h264_nvenc", "expected NVENC, got software fallback");
    }

    #[test]
    #[ignore]
    fn nvenc_hevc_engages() {
        let name = open(true);
        println!("HEVC encoder opened: {name}");
        assert_eq!(name, "hevc_nvenc", "HEVC NVENC did not open");
    }
}
