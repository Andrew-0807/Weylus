//! Wayland capture (Hyprland via xdg-desktop-portal-hyprland): portal ScreenCast → PipeWire →
//! one GStreamer pipeline that also scales and encodes, so frames never leave the GPU and Rust
//! only ever touches compressed access units (a few KB each). See docs/PLAN-LINUX.md.
//!
//! The portal asks once (picker), then the restore token in `<config>/weylus/portal_token`
//! reconnects silently (`allow_token_by_default = true` in xdph.conf makes that the default).

use std::error::Error;
use std::os::fd::{AsRawFd, OwnedFd};
use std::time::Duration;

use ashpd::desktop::screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType};
use ashpd::desktop::{PersistMode, Session};
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app::AppSink;
use tracing::{info, warn};

use crate::capturable::{Capturable, Geometry, Recorder};
use crate::video::mux::Codec;
use crate::video::{gop_frames, peak_bitrate_cap, EncodeParams, EncodedFrame, PixelProvider};

#[derive(Clone)]
pub struct PortalCapturable {
    name: String,
}

impl PortalCapturable {
    pub fn new() -> Self {
        Self {
            name: "Wayland screen (portal)".into(),
        }
    }
}

impl Capturable for PortalCapturable {
    fn name(&self) -> String {
        self.name.clone()
    }

    fn geometry(&self) -> Result<Geometry, Box<dyn Error>> {
        Ok(Geometry::Relative(0.0, 0.0, 1.0, 1.0))
    }

    fn before_input(&mut self) -> Result<(), Box<dyn Error>> {
        Ok(())
    }

    fn recorder(&self, capture_cursor: bool) -> Result<Box<dyn Recorder>, Box<dyn Error>> {
        Ok(Box::new(PortalRecorder::new(capture_cursor)?))
    }
}

/// Portal session state. Field order matters: the PipeWire fd and session go before the runtime
/// that drives their D-Bus connection.
struct PortalSession {
    fd: OwnedFd,
    node: u32,
    size: Option<(i32, i32)>,
    _session: Session<Screencast>,
    _proxy: Screencast,
    _rt: tokio::runtime::Runtime,
}

fn token_path() -> Option<std::path::PathBuf> {
    dirs::config_dir().map(|d| d.join("weylus").join("portal_token"))
}

fn open_session(capture_cursor: bool) -> Result<PortalSession, Box<dyn Error>> {
    // One worker keeps zbus serviced for the session's lifetime; the video thread is not async.
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()?;
    let token = token_path().and_then(|p| std::fs::read_to_string(p).ok());
    let (proxy, session, fd, node, size, new_token) = rt.block_on(async {
        let proxy = Screencast::new().await?;
        let session = proxy.create_session(Default::default()).await?;
        proxy
            .select_sources(
                &session,
                SelectSourcesOptions::default()
                    .set_cursor_mode(if capture_cursor {
                        CursorMode::EMBEDDED
                    } else {
                        CursorMode::HIDDEN
                    })
                    .set_sources(SourceType::MONITOR)
                    .set_multiple(false)
                    .set_persist_mode(PersistMode::ExplicitlyRevoked)
                    .set_restore_token(token.as_deref().map(str::trim)),
            )
            .await?
            .response()?;
        let streams = proxy
            .start(&session, None, Default::default())
            .await?
            .response()?;
        let stream = streams
            .streams()
            .first()
            .ok_or("portal returned no stream")?;
        let (node, size) = (stream.pipe_wire_node_id(), stream.size());
        let new_token = streams.restore_token().map(str::to_owned);
        let fd = proxy
            .open_pipe_wire_remote(&session, Default::default())
            .await?;
        Ok::<_, Box<dyn Error>>((proxy, session, fd, node, size, new_token))
    })?;
    if let (Some(t), Some(p)) = (new_token, token_path()) {
        let _ = std::fs::create_dir_all(p.parent().unwrap());
        if let Err(e) = std::fs::write(&p, t) {
            warn!("Could not save portal restore token: {e}");
        }
    }
    info!("Portal screencast: PipeWire node {node}, size {size:?}");
    Ok(PortalSession {
        fd,
        node,
        size,
        _session: session,
        _proxy: proxy,
        _rt: rt,
    })
}

/// Encoder backends, best first. Each entry: (encoder element, upload/convert/scale chain with
/// `{caps}` for the output-size caps, encoder properties).
const H264: &[(&str, &str, &str)] = &[
    // NVENC. GL imports the DMA-BUF and converts to NV12 on the GPU; NVENC reads GL memory via
    // CUDA interop. (cudaconvertscale needs NVRTC, which a plain driver install lacks.)
    // glcolorscale only scales RGBA, so `{glscale}` is RGBA -> scale -> convert, inserted only
    // when downscaling.
    (
        "nvh264enc",
        "glupload ! glcolorconvert ! {glscale}video/x-raw(memory:GLMemory),format=NV12",
        "preset=p1 tune=ultra-low-latency rc-mode=cbr bframes=0 rc-lookahead=0 zerolatency=true aud=false gop-size={gop} bitrate={kbps}",
    ),
    (
        "vah264lpenc",
        "vapostproc ! video/x-raw(memory:VAMemory),format=NV12{caps}",
        "rate-control=cbr b-frames=0 target-usage=7 key-int-max={gop} bitrate={kbps}",
    ),
    (
        "vah264enc",
        "vapostproc ! video/x-raw(memory:VAMemory),format=NV12{caps}",
        "rate-control=cbr b-frames=0 target-usage=7 key-int-max={gop} bitrate={kbps}",
    ),
    (
        "x264enc",
        "videoconvertscale ! video/x-raw,format=I420{caps}",
        "tune=zerolatency speed-preset=ultrafast bframes=0 key-int-max={gop} bitrate={kbps}",
    ),
];

const H265: &[(&str, &str, &str)] = &[
    (
        "nvh265enc",
        "glupload ! glcolorconvert ! {glscale}video/x-raw(memory:GLMemory),format=NV12",
        "preset=p1 tune=ultra-low-latency rc-mode=cbr bframes=0 rc-lookahead=0 zerolatency=true aud=false gop-size={gop} bitrate={kbps}",
    ),
    (
        "vah265lpenc",
        "vapostproc ! video/x-raw(memory:VAMemory),format=NV12{caps}",
        "rate-control=cbr b-frames=0 target-usage=7 key-int-max={gop} bitrate={kbps}",
    ),
    (
        "vah265enc",
        "vapostproc ! video/x-raw(memory:VAMemory),format=NV12{caps}",
        "rate-control=cbr b-frames=0 target-usage=7 key-int-max={gop} bitrate={kbps}",
    ),
    (
        "x265enc",
        "videoconvertscale ! video/x-raw,format=I420{caps}",
        "tune=zerolatency speed-preset=ultrafast key-int-max={gop} bitrate={kbps}",
    ),
];

/// Fit `native` inside `max` keeping aspect, even dimensions. `None` = no scaling needed.
fn fit(native: (usize, usize), max: (usize, usize)) -> Option<(usize, usize)> {
    let (w, h) = native;
    let scale = (max.0 as f64 / w as f64).min(max.1 as f64 / h as f64);
    if scale >= 1.0 {
        return None;
    }
    let even = |v: f64| ((v as usize) & !1).max(2);
    Some((even(w as f64 * scale), even(h as f64 * scale)))
}

struct Running {
    pipeline: gst::Pipeline,
    sink: AppSink,
    params: EncodeParams,
    codec: Codec,
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

pub struct PortalRecorder {
    /// Declared first so the pipeline stops before the session's fd closes.
    running: Option<Running>,
    /// Encoders that failed on this machine; skipped on the next rebuild.
    broken: Vec<&'static str>,
    session: PortalSession,
}

impl PortalRecorder {
    fn new(capture_cursor: bool) -> Result<Self, Box<dyn Error>> {
        gst::init()?;
        Ok(Self {
            running: None,
            broken: vec![],
            session: open_session(capture_cursor)?,
        })
    }

    fn build(&self, params: &EncodeParams) -> Result<Running, Box<dyn Error>> {
        let available = |list: &'static [(&'static str, &'static str, &'static str)]| {
            list.iter().copied().find(|(enc, _, _)| {
                !self.broken.contains(enc) && gst::ElementFactory::find(enc).is_some()
            })
        };
        // HEVC falls back to H.264 when no H.265 encoder works, like the Windows MFT path.
        let (codec, (enc, chain, props)) = match params.hevc.then(|| available(H265)).flatten() {
            Some(e) => (Codec::Hevc, e),
            None => (
                Codec::H264,
                available(H264).ok_or("no working H.264 encoder (install gst-plugins-bad/ugly)")?,
            ),
        };

        let native = self
            .session
            .size
            .map(|(w, h)| (w.max(2) as usize, h.max(2) as usize))
            .unwrap_or((1920, 1080));
        let out = fit(native, (params.max_width, params.max_height));
        let caps = out.map_or(String::new(), |(w, h)| {
            format!(",width={w},height={h},pixel-aspect-ratio=1/1")
        });
        let (ow, oh) = out.unwrap_or(native);
        let kbps = peak_bitrate_cap(ow as u32, oh as u32, params.usb_link) / 1000;
        let rate = if params.fps > 0 {
            format!("videorate drop-only=true max-rate={} ! ", params.fps)
        } else {
            String::new()
        };
        let parse = match codec {
            Codec::H264 => {
                "h264parse config-interval=-1 ! video/x-h264,stream-format=byte-stream,alignment=au"
            }
            Codec::Hevc => {
                "h265parse config-interval=-1 ! video/x-h265,stream-format=byte-stream,alignment=au"
            }
        };
        // The leaky single-buffer queue is the backpressure point: if the client link or the
        // encoder falls behind, raw frames are dropped here, never encoded ones, so the P-frame
        // chain stays intact and latency never grows past one frame.
        let desc = format!(
            "pipewiresrc fd={fd} path={node} always-copy=false do-timestamp=true ! {rate}\
             queue leaky=downstream max-size-buffers=1 max-size-bytes=0 max-size-time=0 ! \
             {chain} ! {enc} {props} ! {parse} ! \
             appsink name=sink sync=false max-buffers=1 drop=false enable-last-sample=false",
            fd = self.session.fd.as_raw_fd(),
            node = self.session.node,
            chain = chain.replace("{caps}", &caps).replace(
                "{glscale}",
                &out.map_or(String::new(), |_| format!(
                    "video/x-raw(memory:GLMemory),format=RGBA ! glcolorscale ! \
                     video/x-raw(memory:GLMemory),format=RGBA{caps} ! glcolorconvert ! "
                )),
            ),
            props = props
                .replace("{gop}", &gop_frames(params.usb_link).to_string())
                .replace("{kbps}", &kbps.to_string()),
        );
        info!(
            "Linux video: {enc} {native:?} -> {:?}, {kbps} kbps: {desc}",
            out.unwrap_or(native)
        );

        let pipeline = gst::parse::launch(&desc)?
            .downcast::<gst::Pipeline>()
            .map_err(|_| "not a pipeline")?;
        let sink = pipeline
            .by_name("sink")
            .and_then(|e| e.downcast::<AppSink>().ok())
            .ok_or("appsink missing")?;
        let running = Running {
            pipeline,
            sink,
            params: *params,
            codec,
        };
        running.pipeline.set_state(gst::State::Playing)?;
        Ok(running)
    }

    /// Name of the encoder that is (or would be) running, for the error/fallback path.
    fn encoder_of(running: &Running) -> Option<&'static str> {
        let list = match running.codec {
            Codec::H264 => H264,
            Codec::Hevc => H265,
        };
        list.iter().map(|(e, _, _)| *e).find(|e| {
            running
                .pipeline
                .iterate_elements()
                .into_iter()
                .flatten()
                .any(|el| el.factory().map_or(false, |f| f.name() == *e))
        })
    }
}

impl Recorder for PortalRecorder {
    fn capture(&mut self) -> Result<PixelProvider<'_>, Box<dyn Error>> {
        Err("portal recorder only produces encoded frames".into())
    }

    fn capture_encoded(
        &mut self,
        timeout: Duration,
        params: &EncodeParams,
    ) -> Result<Option<EncodedFrame>, Box<dyn Error>> {
        if self.running.as_ref().map(|r| r.params) != Some(*params) {
            self.running = None; // stop the old pipeline before the new one connects
            self.running = Some(self.build(params)?);
        }
        let running = self.running.as_ref().unwrap();

        if let Some(msg) = running
            .pipeline
            .bus()
            .and_then(|b| b.pop_filtered(&[gst::MessageType::Error]))
        {
            if let gst::MessageView::Error(err) = msg.view() {
                // Retry with the next encoder: a present-but-unusable encoder (no NVIDIA GPU,
                // VA driver mismatch) only shows up once the pipeline runs.
                if let Some(enc) = Self::encoder_of(running) {
                    warn!("{enc} failed, trying the next encoder");
                    self.broken.push(enc);
                }
                self.running = None;
                return Err(format!("video pipeline: {} ({:?})", err.error(), err.debug()).into());
            }
        }

        let Some(sample) = running
            .sink
            .try_pull_sample(gst::ClockTime::from_nseconds(timeout.as_nanos() as u64))
        else {
            return Ok(None);
        };
        let buffer = sample.buffer().ok_or("sample without buffer")?;
        let s = sample
            .caps()
            .and_then(|c| c.structure(0).map(|s| s.to_owned()))
            .ok_or("sample without caps")?;
        let map = buffer.map_readable()?;
        Ok(Some(EncodedFrame {
            data: map.as_slice().to_vec(),
            width: s.get::<i32>("width")? as usize,
            height: s.get::<i32>("height")? as usize,
            keyframe: !buffer.flags().contains(gst::BufferFlags::DELTA_UNIT),
            codec: running.codec,
        }))
    }

    fn request_keyframe(&mut self) {
        if let Some(r) = &self.running {
            let ev = gst::event::CustomUpstream::new(
                gst::Structure::builder("GstForceKeyUnit")
                    .field("all-headers", true)
                    .build(),
            );
            r.sink.send_event(ev);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fit;

    #[test]
    fn fit_keeps_aspect_and_even_sizes() {
        assert_eq!(fit((2560, 1440), (3000, 3000)), None);
        assert_eq!(fit((2560, 1440), (1920, 1080)), Some((1920, 1080)));
        assert_eq!(fit((2560, 1440), (1280, 1280)), Some((1280, 720)));
        assert_eq!(fit((2561, 1441), (1001, 2000)), Some((1000, 562)));
    }

    /// Needs a live Hyprland session (portal picker on first run):
    /// `cargo test --lib portal -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_capture_encodes_both_codecs() {
        use crate::capturable::Recorder;
        use crate::video::{EncodeParams, VideoEncoder};
        use std::time::{Duration, Instant};

        let mut rec = super::PortalRecorder::new(true).expect("portal session");
        for hevc in [false, true] {
            let params = EncodeParams {
                hevc,
                usb_link: true,
                max_width: 4096,
                max_height: 2160,
                fps: 0,
            };
            let bytes = std::rc::Rc::new(std::cell::Cell::new(0usize));
            let mut enc: Option<Box<VideoEncoder>> = None;
            let (mut frames, mut keys, mut max_gap) = (0, 0, Duration::ZERO);
            let start = Instant::now();
            let mut last = Instant::now();
            while start.elapsed() < Duration::from_secs(5) {
                let Some(f) = rec
                    .capture_encoded(Duration::from_millis(100), &params)
                    .unwrap()
                else {
                    continue;
                };
                if frames > 0 {
                    max_gap = max_gap.max(last.elapsed());
                }
                last = Instant::now();
                if enc.is_none() {
                    assert!(f.keyframe, "first frame must be an IDR");
                    let b = bytes.clone();
                    enc = Some(VideoEncoder::new(&f, move |d| b.set(b.get() + d.len())));
                }
                enc.as_mut().unwrap().push(&f);
                frames += 1;
                keys += f.keyframe as usize;
                if frames == 1 {
                    println!("{:?} {}x{}", f.codec, f.width, f.height);
                }
            }
            println!(
                "hevc={hevc}: {frames} frames ({:.1} fps), {keys} keyframes, max gap {max_gap:?}, {} KB muxed",
                frames as f64 / 5.0,
                bytes.get() / 1024
            );
            assert!(frames > 0 && bytes.get() > 0);
        }
    }
}
