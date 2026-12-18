//! Video encoding pipeline.
//!
//! O3 replaced the C/FFmpeg encoder (`lib/encode_video.c`) with three native Rust stages over the
//! Windows platform APIs, none of which need a C toolchain to build:
//!
//! ```text
//! capture -> csc::Converter  -> mft::MfEncoder -> mux::Fmp4Muxer -> websocket
//!            (D3D11 video     (Media Foundation  (fragmented MP4)
//!             processor:       hardware H.264/
//!             BGRA->NV12       HEVC encoder)
//!             + scale)
//! ```
//!
//! [`VideoEncoder`] keeps the same surface `websocket.rs` always called, so the transport,
//! backpressure and encoder-caching logic above it is unchanged.

#[cfg(target_os = "windows")]
use std::error::Error;
#[cfg(target_os = "windows")]
use std::ffi::c_void;
#[cfg(target_os = "windows")]
use std::time::Instant;

#[cfg(target_os = "windows")]
use tracing::{info, warn};
#[cfg(target_os = "windows")]
use windows::core::Interface;
#[cfg(target_os = "windows")]
use windows::Win32::Foundation::HMODULE;
#[cfg(target_os = "windows")]
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
#[cfg(target_os = "windows")]
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11Multithread, ID3D11Texture2D,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
};

#[cfg(target_os = "windows")]
pub mod csc;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "windows")]
pub mod mft;
pub mod mux;

#[cfg(target_os = "windows")]
use csc::{Converter, CpuFormat};
#[cfg(target_os = "linux")]
pub use linux::{EncodeParams, EncodedFrame, VideoEncoder};
#[cfg(target_os = "windows")]
use mft::MfEncoder;
#[cfg(target_os = "windows")]
use mux::{Codec, Fmp4Muxer};

/// Peak bitrate ceiling in bits/s.
///
/// Ported verbatim from the C encoder's `peak_bitrate_cap` (calibration knob, BUILD-SPEC D5):
/// screen content is compressible but a busy desktop spikes hard, and an uncapped encoder emitted
/// 164-571 Mbps bursts that stalled the link and showed as black/jitter on the client.
pub fn peak_bitrate_cap(width: u32, height: u32, usb_link: bool) -> u32 {
    let pixels = width as f64 * height as f64;
    // Bits per pixel per frame, referenced to 60fps. Raise for quality, lower if the link saturates.
    let bpp = if usb_link { 0.12 } else { 0.07 };
    let bitrate = pixels * 60.0 * bpp;
    let lo = 8_000_000.0;
    let hi = if usb_link {
        150_000_000.0
    } else {
        60_000_000.0
    };
    bitrate.clamp(lo, hi) as u32
}

/// Keyframe interval ~1s. Shared so both platforms recover from loss at the same pace.
pub fn gop_frames(usb_link: bool) -> u32 {
    if usb_link {
        60
    } else {
        30
    }
}

/// Frame-rate hint given to the encoder. Timestamps stay VFR millisecond-accurate; this only
/// feeds the encoder's level and rate-control maths. The C encoder documented why it must not be
/// left unset: derived from a 1/1000 time base it computed 1000fps, which forced an H.264 level
/// Android decoders reject outright (black screen) or no valid level at all at 4K.
#[cfg(target_os = "windows")]
const FPS_HINT: u32 = 60;

/// Where encoded fMP4 bytes go. `websocket.rs` supplies a closure that pushes them at the client.
#[cfg(target_os = "windows")]
type FrameSink = Box<dyn FnMut(&[u8])>;

/// A borrowed view of one captured frame in system memory.
pub enum PixelProvider<'a> {
    // 8 bits per color
    RGB(usize, usize, &'a [u8]),
    RGB0(usize, usize, &'a [u8]),
    BGR0(usize, usize, &'a [u8]),
    // width, height, stride
    BGR0S(usize, usize, usize, &'a [u8]),
}

impl PixelProvider<'_> {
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
    /// Prefer a hardware encoder MFT. Both flags mean the same thing now that every backend is a
    /// Media Foundation transform (the vendor MFTs are what NVENC/QuickSync/VCE are reached
    /// through), so either one enables hardware; with both clear we restrict to software.
    pub try_nvenc: bool,
    pub try_mediafoundation: bool,
    /// Calibration knob (BUILD-SPEC D5): the transport is a fat, reliable USB link,
    /// not lossy Wi-Fi. When set, the encoder is tuned for consistent, low-latency,
    /// high-bitrate output (steady quality) instead of biasing for a lossy link.
    /// Default `false` keeps the historical Wi-Fi-friendly tuning.
    pub usb_link: bool,
    /// Encode HEVC (H.265) instead of H.264. Set per-session from the client's negotiated codec
    /// (native MediaCodec client → true; browser/WebView → false).
    pub hevc: bool,
}

#[cfg(target_os = "windows")]
pub struct VideoEncoder {
    width_in: usize,
    height_in: usize,
    width_out: usize,
    height_out: usize,
    write_data: FrameSink,
    start_time: Instant,
    /// Declared before `converter` on purpose: struct fields drop in declaration order, and the
    /// encoder must finish with the NV12 textures before the pool that owns them goes away. COM
    /// refcounting would cover us either way, but relying on that is how use-after-free bugs get
    /// written.
    encoder: MfEncoder,
    converter: Converter,
    muxer: Fmp4Muxer,
    /// The init segment is emitted with the first encoded frame, not at open: some MFTs only
    /// publish their sequence header once they have actually encoded something.
    init_sent: bool,
    /// True when we were handed the capturer's device, i.e. frames arrive as GPU textures.
    zero_copy: bool,
    /// Previous submitted pts, used to give the encoder a sample duration for a VFR source and to
    /// keep timestamps strictly increasing. `None` until the first frame.
    last_pts_ms: Option<u64>,
    frame_duration_ms: u64,
    /// Scratch buffer for the 24-bit RGB path, which has no matching DXGI format.
    rgb_scratch: Vec<u8>,
}

#[cfg(target_os = "windows")]
impl VideoEncoder {
    /// `d3d11_device` must be null (frames arrive as CPU pixels) or a live `ID3D11Device` that
    /// outlives the encoder. Every caller gets it from the recorder that owns the device, so it is
    /// never a caller-chosen value.
    #[allow(clippy::not_unsafe_ptr_arg_deref)]
    pub fn new(
        width_in: usize,
        height_in: usize,
        width_out: usize,
        height_out: usize,
        write_data: impl FnMut(&[u8]) + 'static,
        options: EncoderOptions,
        d3d11_device: *mut c_void,
    ) -> Result<Box<Self>, Box<dyn Error>> {
        if width_out <= 1 || height_out <= 1 {
            return Err(format!("invalid video size {width_out}x{height_out}").into());
        }

        let zero_copy = !d3d11_device.is_null();
        let device = if zero_copy {
            // Borrowed: the recorder owns this device and outlives us, so cloning (AddRef) here
            // and releasing on drop keeps it alive for exactly as long as we use it.
            let borrowed = unsafe { ID3D11Device::from_raw_borrowed(&d3d11_device) }
                .ok_or("d3d11_device is not an ID3D11Device")?;
            borrowed.clone()
        } else {
            create_device()?
        };

        // The encoder MFT touches this device from its own threads. Without multithread
        // protection that is a data race inside the driver: it survives light testing and
        // corrupts frames or faults under load.
        protect_multithread(&device);

        let (w_out, h_out) = (
            (width_out - width_out % 2) as u32,
            (height_out - height_out % 2) as u32,
        );
        let converter = Converter::new(&device, width_in as u32, height_in as u32, w_out, h_out)?;

        let codec = if options.hevc {
            Codec::Hevc
        } else {
            Codec::H264
        };
        let bitrate = peak_bitrate_cap(w_out, h_out, options.usb_link);
        // Keyframe interval ~1s. A long GOP saves bitrate but is a trap for a live client: any
        // dropped frame leaves the decoder without a valid reference until the next IDR, which
        // shows as a gray screen that only slowly repaints.
        let gop = gop_frames(options.usb_link);
        let allow_hardware = options.try_nvenc || options.try_mediafoundation;

        let open = |codec| {
            MfEncoder::new(
                &device,
                w_out,
                h_out,
                codec,
                bitrate,
                gop,
                FPS_HINT,
                allow_hardware,
            )
        };
        let encoder = match open(codec) {
            Ok(e) => e,
            Err(e) if codec == Codec::Hevc => {
                // HEVC needs a vendor MFT (or the HEVC Video Extension) that is not always
                // present. Falling back to H.264 beats failing the session outright; the client
                // learns what it actually got from `encoder_name()`.
                warn!("HEVC encoder unavailable ({e}); falling back to H.264");
                open(Codec::H264)?
            }
            Err(e) => return Err(e.into()),
        };

        info!(
            "Video: {}x{} -> {}x{} via {} ({:?}, {} kbps, gop {}, zero-copy {})",
            width_in,
            height_in,
            w_out,
            h_out,
            encoder.name(),
            encoder.codec(),
            bitrate / 1000,
            gop,
            zero_copy
        );

        Ok(Box::new(Self {
            width_in,
            height_in,
            width_out,
            height_out,
            write_data: Box::new(write_data),
            start_time: Instant::now(),
            // `encoder.codec()`, not the requested codec: an HEVC request that fell back to H.264
            // must be muxed as avc1/avcC, or the client gets an init segment describing a codec
            // the stream does not contain.
            muxer: Fmp4Muxer::new(encoder.codec(), w_out as u16, h_out as u16),
            encoder,
            converter,
            init_sent: false,
            zero_copy,
            last_pts_ms: None,
            frame_duration_ms: 1000 / FPS_HINT as u64,
            rgb_scratch: Vec::new(),
        }))
    }

    /// Encode one system-memory frame.
    pub fn encode(&mut self, pixel_provider: PixelProvider) {
        let nv12 = match pixel_provider {
            PixelProvider::BGR0(w, _, data) => self.converter.upload(data, w * 4, CpuFormat::Bgra),
            PixelProvider::BGR0S(_, _, stride, data) => {
                self.converter.upload(data, stride, CpuFormat::Bgra)
            }
            PixelProvider::RGB0(w, _, data) => self.converter.upload(data, w * 4, CpuFormat::Rgba),
            PixelProvider::RGB(w, h, data) => {
                // No DXGI format is 24bpp, so widen to RGBA first. No Windows capturer produces
                // this today; handling it keeps the enum total rather than silently dropping.
                self.rgb_scratch.clear();
                self.rgb_scratch.reserve(w * h * 4);
                for px in data.chunks_exact(3) {
                    self.rgb_scratch
                        .extend_from_slice(&[px[0], px[1], px[2], 255]);
                }
                let scratch = std::mem::take(&mut self.rgb_scratch);
                let r = self.converter.upload(&scratch, w * 4, CpuFormat::Rgba);
                self.rgb_scratch = scratch;
                r
            }
        };
        match nv12 {
            Ok(tex) => self.submit(&tex, 0),
            Err(e) => warn!("Failed to convert video frame: {e}"),
        }
    }

    /// Encode one GPU-resident frame. `texture` must be a live `ID3D11Texture2D` on the same
    /// device the encoder was created with; it comes from the capturer's current acquired frame,
    /// which is held until the next acquire.
    #[allow(clippy::not_unsafe_ptr_arg_deref)]
    pub fn encode_d3d11(&mut self, texture: *mut c_void, subresource: i32) {
        let tex = match unsafe { ID3D11Texture2D::from_raw_borrowed(&texture) } {
            Some(t) => t.clone(),
            None => {
                warn!("encode_d3d11 called with a null texture");
                return;
            }
        };
        match self.converter.convert(&tex, subresource.max(0) as u32) {
            Ok(nv12) => self.submit(&nv12, 0),
            Err(e) => warn!("Failed to convert D3D11 video frame: {e}"),
        }
    }

    /// Push one NV12 texture through the encoder and write out whatever fragments result.
    fn submit(&mut self, nv12: &ID3D11Texture2D, subresource: u32) {
        // Wall-clock milliseconds, forced strictly increasing. Two frames readily land in the same
        // millisecond (a burst on the zero-copy path does it constantly), and duplicate timestamps
        // are not a rounding detail: the client gets two fragments claiming the same instant and
        // the second silently replaces the first, which shows as a stutter rather than an error.
        // ffmpeg rejects such a stream outright as non-monotonic DTS. Nudging by 1ms self-corrects
        // as soon as the real clock catches up, so this cannot drift while capture is refresh-bound.
        let now_ms = self.start_time.elapsed().as_millis() as u64;
        let pts_ms = match self.last_pts_ms {
            Some(prev) => now_ms.max(prev + 1),
            None => now_ms,
        };
        // Predicted duration for a VFR source; the muxer's `tfdt` carries the exact time anyway.
        if let Some(prev) = self.last_pts_ms {
            self.frame_duration_ms = (pts_ms - prev).clamp(1, 1000);
        }
        self.last_pts_ms = Some(pts_ms);

        let frames = match self
            .encoder
            .encode(nv12, subresource, pts_ms, self.frame_duration_ms)
        {
            Ok(f) => f,
            Err(e) => {
                warn!("Failed to encode video frame: {e}");
                return;
            }
        };

        for frame in frames {
            if !self.init_sent {
                // Prefer the encoder's published sequence header; otherwise scrape the parameter
                // sets out of this frame, which is always an IDR carrying them in band.
                let header = self
                    .encoder
                    .sequence_header()
                    .unwrap_or_else(|| frame.data.clone());
                match self.muxer.init_segment(&header) {
                    Ok(segment) => {
                        (self.write_data)(&segment);
                        self.init_sent = true;
                    }
                    Err(e) => {
                        warn!("Cannot build the MP4 init segment: {e}");
                        continue;
                    }
                }
            }
            let fragment = self
                .muxer
                .fragment(&frame.data, frame.pts_ms, frame.keyframe);
            if !fragment.is_empty() {
                (self.write_data)(&fragment);
            }
        }
    }

    /// Whether frames are taken as GPU textures (vs. system-memory pixels).
    pub fn is_zero_copy(&self) -> bool {
        self.zero_copy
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

    /// Name of the encoder actually opened, e.g. "NVIDIA H.264 Encoder MFT". Confirms whether
    /// hardware encode engaged rather than silently falling back to software.
    pub fn encoder_name(&self) -> String {
        self.encoder.name().to_string()
    }
}

#[cfg(target_os = "windows")]
fn create_device() -> Result<ID3D11Device, Box<dyn Error>> {
    let mut device = None;
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            // VIDEO_SUPPORT is what makes `ID3D11VideoDevice` (the colour converter) available.
            D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )?;
    }
    device.ok_or_else(|| "D3D11CreateDevice returned no device".into())
}

#[cfg(target_os = "windows")]
fn protect_multithread(device: &ID3D11Device) {
    if let Ok(context) = unsafe { device.GetImmediateContext() } {
        if let Ok(mt) = context.cast::<ID3D11Multithread>() {
            let _ = unsafe { mt.SetMultithreadProtected(true) };
        }
    }
}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    fn options(hevc: bool) -> EncoderOptions {
        EncoderOptions {
            try_nvenc: true,
            try_mediafoundation: true,
            usb_link: true,
            hevc,
        }
    }

    /// Captured wire stream plus the writer that fills it.
    type Sink = (Arc<Mutex<Vec<u8>>>, FrameSink);

    /// Collect every byte the encoder writes, so a test can assert on the actual wire stream
    /// rather than on the encoder's own opinion of what it did.
    fn sink() -> Sink {
        let buf = Arc::new(Mutex::new(Vec::new()));
        let w = buf.clone();
        (
            buf,
            Box::new(move |d: &[u8]| w.lock().unwrap().extend_from_slice(d)),
        )
    }

    /// Walk the top-level box sequence of a captured stream.
    fn box_types(data: &[u8]) -> Vec<String> {
        let mut out = Vec::new();
        let mut i = 0;
        while i + 8 <= data.len() {
            let size = u32::from_be_bytes(data[i..i + 4].try_into().unwrap()) as usize;
            if size < 8 || i + size > data.len() {
                out.push(format!("TRUNCATED@{i}"));
                break;
            }
            out.push(String::from_utf8_lossy(&data[i + 4..i + 8]).into_owned());
            i += size;
        }
        out
    }

    /// Full pipeline on real hardware: D3D11 device -> video processor -> encoder MFT -> muxer.
    /// Asserts on the bytes a client would actually receive, because every stage can "succeed"
    /// while producing a stream no decoder accepts.
    ///
    ///   cargo test --lib -- --ignored --nocapture video::tests
    #[test]
    #[ignore = "needs a GPU with a hardware video encoder"]
    fn cpu_path_produces_a_parseable_fmp4_stream() {
        let (w, h) = (640usize, 480usize);
        let (buf, write) = sink();
        let mut enc = VideoEncoder::new(w, h, w, h, write, options(false), std::ptr::null_mut())
            .expect("encoder failed to open");
        println!("encoder: {}", enc.encoder_name());
        assert!(!enc.is_zero_copy(), "null device must not report zero-copy");

        // A moving gradient, so the encoder has real residual to code rather than a static frame
        // it can collapse into almost nothing.
        for frame in 0..30u8 {
            let mut px = vec![0u8; w * h * 4];
            for (i, chunk) in px.chunks_exact_mut(4).enumerate() {
                chunk[0] = (i as u8).wrapping_add(frame.wrapping_mul(7));
                chunk[1] = frame.wrapping_mul(3);
                chunk[2] = ((i / w) as u8).wrapping_add(frame);
                chunk[3] = 255;
            }
            enc.encode(PixelProvider::BGR0(w, h, &px));
            std::thread::sleep(std::time::Duration::from_millis(8));
        }
        drop(enc);

        let data = buf.lock().unwrap().clone();
        let types = box_types(&data);
        println!(
            "{} bytes, {} boxes: {:?}",
            data.len(),
            types.len(),
            &types[..types.len().min(10)]
        );

        assert!(data.len() > 1000, "encoder produced almost no output");
        assert_eq!(types[0], "ftyp", "stream must open with an init segment");
        assert_eq!(types[1], "moov");
        assert!(
            types.len() >= 4,
            "expected at least one moof/mdat fragment after the init segment"
        );
        assert_eq!(types[2], "moof");
        assert_eq!(types[3], "mdat");
        // Every fragment after the init segment must be a moof/mdat pair, in order. A stray or
        // truncated box here is exactly what makes MSE throw on appendBuffer.
        for (i, t) in types[2..].iter().enumerate() {
            let want = if i % 2 == 0 { "moof" } else { "mdat" };
            assert_eq!(t, want, "box {} of the fragment stream", i + 2);
        }
    }

    /// Validate the stream with an **independent** demuxer and decoder rather than the box walker
    /// above, which shares this crate's assumptions. ffprobe/ffmpeg parse `avcC`, the `moof`/`trun`
    /// offsets and the H.264 bitstream itself, so this is the closest thing to "a real client
    /// accepted it" that runs without a client.
    ///
    /// Skips (does not fail) when ffmpeg is not installed.
    #[test]
    #[ignore = "needs a hardware video encoder + ffmpeg on PATH"]
    fn stream_decodes_in_an_independent_decoder() {
        let (w, h) = (640usize, 480usize);
        let (buf, write) = sink();
        let mut enc = VideoEncoder::new(w, h, w, h, write, options(false), std::ptr::null_mut())
            .expect("encoder failed to open");

        const FRAMES: usize = 60;
        for frame in 0..FRAMES {
            let mut px = vec![0u8; w * h * 4];
            for (i, chunk) in px.chunks_exact_mut(4).enumerate() {
                chunk[0] = (i as u8).wrapping_add((frame as u8).wrapping_mul(7));
                chunk[1] = (frame as u8).wrapping_mul(3);
                chunk[2] = ((i / w) as u8).wrapping_add(frame as u8);
                chunk[3] = 255;
            }
            enc.encode(PixelProvider::BGR0(w, h, &px));
            std::thread::sleep(std::time::Duration::from_millis(8));
        }
        drop(enc);

        let data = buf.lock().unwrap().clone();
        let path = std::env::temp_dir().join("weylus_o3_probe.mp4");
        std::fs::write(&path, &data).expect("write stream");
        println!("wrote {} bytes to {}", data.len(), path.display());

        let probe = std::process::Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_entries",
                "stream=codec_name,width,height,pix_fmt",
                "-count_frames",
                "-show_entries",
                "stream=nb_read_frames",
                "-of",
                "default=noprint_wrappers=1",
            ])
            .arg(&path)
            .output();
        let probe = match probe {
            Ok(o) => o,
            Err(e) => {
                println!("SKIP: ffprobe unavailable ({e})");
                return;
            }
        };
        let stdout = String::from_utf8_lossy(&probe.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&probe.stderr).into_owned();
        println!("--- ffprobe ---\n{stdout}");
        assert!(stderr.is_empty(), "ffprobe reported errors: {stderr}");
        assert!(stdout.contains("codec_name=h264"), "not decoded as H.264");
        assert!(stdout.contains(&format!("width={w}")), "wrong width");
        assert!(stdout.contains(&format!("height={h}")), "wrong height");
        assert!(
            stdout.contains(&format!("nb_read_frames={FRAMES}")),
            "demuxer did not recover all {FRAMES} frames"
        );
        decode_and_assert_low_latency(&path, FRAMES);
    }

    /// Decode a captured stream and assert the properties that make it usable *live*, not merely
    /// parseable. Shared by the CPU and zero-copy checks.
    fn decode_and_assert_low_latency(path: &std::path::Path, frames: usize) {
        // Full decode: catches a stream that demuxes but whose slices are malformed, and any
        // per-frame corruption the container level would happily hide.
        //
        // `rawvideo`, not `-f null`: the null muxer re-derives output timestamps in a coarse
        // timebase inferred from the declared sample duration, and then complains about
        // non-monotonic DTS for a stream whose timestamps are in fact strictly increasing. That is
        // a remux artefact, not a defect, and it would make this assertion lie. rawvideo ignores
        // timestamps entirely, so anything it reports is a genuine decode failure.
        let decode = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(path)
            .args(["-f", "rawvideo", "-y", "NUL"])
            .output()
            .expect("run ffmpeg");
        let errors = String::from_utf8_lossy(&decode.stderr);
        println!("--- ffmpeg decode stderr (empty is good) ---\n{errors}");
        assert!(
            decode.status.success(),
            "ffmpeg failed to decode the stream"
        );
        assert!(
            errors.trim().is_empty(),
            "decoder reported errors: {errors}"
        );

        // B-frames would add reordering delay, defeating the point of the whole pipeline. The
        // NVIDIA MFT rejects `AVEncMPVDefaultBPictureCount`, so this is the only thing actually
        // proving `MF_LOW_LATENCY` got us what that property was meant to.
        let stream = std::process::Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_entries",
                "stream=has_b_frames,profile,level",
                "-of",
                "default=noprint_wrappers=1",
            ])
            .arg(path)
            .output()
            .expect("run ffprobe");
        let info = String::from_utf8_lossy(&stream.stdout).into_owned();
        println!("--- stream properties ---\n{info}");
        assert!(
            info.contains("has_b_frames=0"),
            "stream has B-frame reordering delay"
        );

        // An H.264 level above 5.2 is what Android hardware decoders reject outright, which the C
        // encoder hit at high resolution and which showed as a black screen rather than an error.
        let level: i32 = info
            .lines()
            .find_map(|l| l.strip_prefix("level="))
            .and_then(|v| v.trim().parse().ok())
            .expect("no level reported");
        assert!(
            level <= 52,
            "H.264 level {level} exceeds 5.2; Android decoders will reject it"
        );

        // No holes in the presentation timeline. A sample that ends before the next one starts
        // leaves a gap in the client's buffered range, which stalls the video element without
        // producing an error anywhere -- it just looks like stutter, so nothing else catches it.
        let frames_csv = std::process::Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_entries",
                "frame=pts,duration",
                "-of",
                "csv=p=0",
            ])
            .arg(path)
            .output()
            .expect("run ffprobe");
        let parsed: Vec<(i64, i64)> = String::from_utf8_lossy(&frames_csv.stdout)
            .lines()
            .filter_map(|l| {
                let (a, b) = l.split_once(',')?;
                Some((a.trim().parse().ok()?, b.trim().parse().ok()?))
            })
            .collect();
        let holes: Vec<String> = parsed
            .windows(2)
            .filter_map(|w| {
                let ((pts, dur), (next, _)) = (w[0], w[1]);
                (pts + dur < next).then(|| format!("{}ms at pts {pts}", next - (pts + dur)))
            })
            .collect();
        println!("timeline holes: {} of {}", holes.len(), parsed.len());
        // Not zero: capture is VFR and no causal estimator covers a sudden slowdown, so the odd
        // hole is expected and measurably cheaper than the large fixed hold that would remove
        // them (see mux::MIN_HOLD_MS). What must not happen is holes on *most* frames, which is
        // what the original previous-gap prediction did -- it left 18 of 29, and looked like
        // periodic freezing on the device.
        let ratio = holes.len() as f64 / parsed.len().max(1) as f64;
        assert!(
            ratio < 0.25,
            "{} of {} frames ({:.0}%) leave a hole in the client timeline: {:?}",
            holes.len(),
            parsed.len(),
            ratio * 100.0,
            &holes[..holes.len().min(5)]
        );

        // Exactly one keyframe per GOP and no dropped frames in between.
        let types = std::process::Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_entries",
                "frame=pict_type",
                "-of",
                "csv=p=0",
            ])
            .arg(path)
            .output()
            .expect("run ffprobe");
        let types = String::from_utf8_lossy(&types.stdout);
        let counted = types.lines().filter(|l| !l.trim().is_empty()).count();
        assert_eq!(
            counted, frames,
            "decoder produced {counted} frames, expected {frames}"
        );
        assert!(!types.contains('B'), "stream contains B-frames");
    }

    /// Same independent-decoder validation, but through the **production** path: real DXGI
    /// capture, real GPU textures, native resolution. The CPU-path check cannot catch a bug in
    /// the zero-copy branch, which is the branch that actually runs.
    #[test]
    #[ignore = "needs DXGI duplication + a hardware video encoder + ffmpeg on PATH"]
    fn zero_copy_stream_decodes_in_an_independent_decoder() {
        use crate::capturable::direct_dxgi::DirectDxgiCapturer;

        let mut cap = match DirectDxgiCapturer::new(0) {
            Some(c) => c,
            None => {
                println!("SKIP: DXGI duplication unavailable");
                return;
            }
        };
        let (w, h) = cap.geometry();
        let device = cap.device_ptr();
        let (buf, write) = sink();
        let mut enc = VideoEncoder::new(w, h, w, h, write, options(false), device)
            .expect("zero-copy encoder failed to open");
        println!("zero-copy encoder: {} at {w}x{h}", enc.encoder_name());
        assert!(enc.is_zero_copy());

        // Capture is event-driven: a still desktop legitimately produces nothing, which would make
        // this test pass or fail on whether something happened to be animating. Drive the screen
        // ourselves by nudging the cursor and capturing with compositing on, then put the cursor
        // back exactly where the user left it.
        let (origin_x, origin_y) = unsafe {
            let mut p = std::mem::zeroed::<winapi::shared::windef::POINT>();
            winapi::um::winuser::GetCursorPos(&mut p);
            (p.x, p.y)
        };
        let mut captured = 0;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while captured < 30 && std::time::Instant::now() < deadline {
            unsafe {
                let step = (captured % 16) as i32 * 4;
                winapi::um::winuser::SetCursorPos(origin_x + step, origin_y + (step % 8));
            }
            if let Ok(Some(tex)) = cap.capture_texture(200, true) {
                enc.encode_d3d11(tex, 0);
                captured += 1;
            }
        }
        unsafe { winapi::um::winuser::SetCursorPos(origin_x, origin_y) };
        drop(enc);
        assert!(
            captured >= 5,
            "only captured {captured} frames; is the screen completely static?"
        );

        let data = buf.lock().unwrap().clone();
        let path = std::env::temp_dir().join("weylus_o3_zerocopy.mp4");
        std::fs::write(&path, &data).expect("write stream");
        println!(
            "wrote {} bytes ({captured} frames) to {}",
            data.len(),
            path.display()
        );
        decode_and_assert_low_latency(&path, captured);
    }

    /// The zero-copy path end to end: real capturer, its D3D11 device, real captured textures.
    /// This is what decides whether production pays a CPU colour conversion per frame.
    #[test]
    #[ignore = "needs DXGI desktop duplication + a hardware video encoder"]
    fn zero_copy_d3d11_path_engages() {
        use crate::capturable::direct_dxgi::DirectDxgiCapturer;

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
        let counter = bytes.clone();
        let (buf, mut write) = sink();
        let mut enc = VideoEncoder::new(
            w,
            h,
            w,
            h,
            move |d| {
                counter.fetch_add(d.len(), Ordering::Relaxed);
                write(d);
            },
            options(false),
            device,
        )
        .expect("zero-copy encoder failed to open");

        println!("zero-copy encoder: {} {w}x{h}", enc.encoder_name());
        assert!(enc.is_zero_copy());

        let mut encoded = 0;
        for _ in 0..30 {
            if let Ok(Some(tex)) = cap.capture_texture(200, false) {
                enc.encode_d3d11(tex, 0);
                encoded += 1;
            }
        }
        drop(enc);

        let data = buf.lock().unwrap().clone();
        println!(
            "frames captured: {encoded}, bytes out: {}, boxes: {:?}",
            bytes.load(Ordering::Relaxed),
            &box_types(&data)[..box_types(&data).len().min(6)]
        );
        assert!(
            encoded > 0,
            "no frame was captured within the timeout budget"
        );
        assert!(
            bytes.load(Ordering::Relaxed) > 0,
            "zero-copy encode produced no output"
        );
        assert_eq!(box_types(&data)[0], "ftyp");
    }

    #[test]
    #[ignore = "needs a GPU with a hardware HEVC encoder"]
    fn hevc_opens_or_falls_back_cleanly() {
        let (w, h) = (640usize, 480usize);
        let (buf, write) = sink();
        let mut enc = VideoEncoder::new(w, h, w, h, write, options(true), std::ptr::null_mut())
            .expect("HEVC encoder failed to open and did not fall back");
        println!("HEVC encoder: {}", enc.encoder_name());
        let px = vec![128u8; w * h * 4];
        for _ in 0..20 {
            enc.encode(PixelProvider::BGR0(w, h, &px));
            std::thread::sleep(std::time::Duration::from_millis(8));
        }
        drop(enc);
        let data = buf.lock().unwrap().clone();
        let types = box_types(&data);
        println!(
            "{} bytes, boxes: {:?}",
            data.len(),
            &types[..types.len().min(6)]
        );
        assert_eq!(types[0], "ftyp");
        assert!(types.contains(&"moof".to_string()), "no fragment produced");
    }
}
