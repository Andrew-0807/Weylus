//! Wayland capture (Hyprland via xdg-desktop-portal-hyprland): portal ScreenCast → PipeWire →
//! one GStreamer pipeline that also scales and encodes, so frames never leave the GPU and Rust
//! only ever touches compressed access units (a few KB each). See docs/PLAN-LINUX.md.
//!
//! The portal asks once per target (picker), then a restore token in `<config>/weylus/` reconnects
//! silently (`allow_token_by_default = true` in xdph.conf makes that the default). The virtual
//! display (`WEYLUS-1`) has its own token: pick it once in the picker.

use std::error::Error;
use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ashpd::desktop::screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType};
use ashpd::desktop::{PersistMode, Session};
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app::AppSink;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use tracing::{debug, info, warn};

use crate::capturable::{Capturable, Geometry, Recorder};
use crate::video::mux::Codec;
use crate::video::{gop_frames, peak_bitrate_cap, EncodeParams, EncodedFrame, PixelProvider};
use crate::virtual_display::{hypr_monitors, relative_to_layout};

type Rect = (f64, f64, f64, f64);

#[derive(Clone)]
pub struct PortalCapturable {
    name: String,
    /// Output this source is bound to (the virtual display); `None` = whatever the user picks.
    output: Option<String>,
    /// Pixel size of the stream the portal handed out. Shared by every clone (the input device
    /// holds one), so input mapping can tell which monitor was picked.
    picked: Arc<Mutex<Option<(i32, i32)>>>,
    /// `geometry()` runs on every pointer event; refreshing the layout at most once a second
    /// keeps hyprctl off that hot path.
    geometry_cache: Arc<Mutex<Option<(Instant, Rect)>>>,
}

impl PortalCapturable {
    /// Any monitor, chosen in the portal picker.
    pub fn new() -> Self {
        Self::with("Wayland screen (portal)".into(), None)
    }

    /// A specific output, e.g. the Hyprland headless virtual display.
    pub fn for_output(output: &str) -> Self {
        Self::with(format!("{output} [Virtual Display]"), Some(output.into()))
    }

    fn with(name: String, output: Option<String>) -> Self {
        Self {
            name,
            output,
            picked: Default::default(),
            geometry_cache: Default::default(),
        }
    }

    fn token_file(&self) -> String {
        match &self.output {
            Some(o) => format!("portal_token_{o}"),
            None => "portal_token".into(),
        }
    }

    fn layout_rect(&self) -> Rect {
        let mons = hypr_monitors();
        let picked = *self.picked.lock().unwrap();
        let target = match &self.output {
            Some(name) => mons.iter().find(|m| &m.name == name),
            // Picker source: identify the monitor by the stream's pixel size when that is
            // unambiguous. Two same-size monitors fall back to the whole layout.
            None => picked.and_then(|(w, h)| {
                let mut same = mons
                    .iter()
                    .filter(|m| (m.px_w as i32, m.px_h as i32) == (w, h));
                match (same.next(), same.next()) {
                    (Some(m), None) => Some(m),
                    _ => None,
                }
            }),
        };
        target.map_or((0.0, 0.0, 1.0, 1.0), |m| relative_to_layout(m, &mons))
    }
}

impl Capturable for PortalCapturable {
    fn name(&self) -> String {
        self.name.clone()
    }

    fn geometry(&self) -> Result<Geometry, Box<dyn Error>> {
        let mut cache = self.geometry_cache.lock().unwrap();
        let rect = match *cache {
            Some((at, r)) if at.elapsed() < Duration::from_secs(1) => r,
            _ => {
                let r = self.layout_rect();
                *cache = Some((Instant::now(), r));
                r
            }
        };
        Ok(Geometry::Relative(rect.0, rect.1, rect.2, rect.3))
    }

    fn before_input(&mut self) -> Result<(), Box<dyn Error>> {
        Ok(())
    }

    fn recorder(&self, capture_cursor: bool) -> Result<Box<dyn Recorder>, Box<dyn Error>> {
        let session = open_session(capture_cursor, &self.token_file())?;
        *self.picked.lock().unwrap() = session.size;
        *self.geometry_cache.lock().unwrap() = None;
        if let (Some(out), Some(size)) = (&self.output, session.size) {
            let real = hypr_monitors().into_iter().find(|m| &m.name == out);
            if real.map_or(false, |m| (m.px_w as i32, m.px_h as i32) != size) {
                warn!(
                    "Portal stream is {size:?} but {out} is not: in the picker choose {out}. \
                     Delete ~/.config/weylus/{} to be asked again.",
                    self.token_file()
                );
            }
        }
        Ok(Box::new(PortalRecorder::new(session, self.output.clone())?))
    }
}

/// ashpd caches one process-wide D-Bus connection whose tasks run on the runtime that first used
/// it, so that runtime must outlive every session: a per-session runtime left the second client's
/// portal calls hanging forever once the first one was dropped.
fn portal_runtime() -> &'static tokio::runtime::Runtime {
    static RT: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("weylus-portal")
            .enable_all()
            .build()
            .expect("portal runtime")
    })
}

struct PortalSession {
    fd: OwnedFd,
    node: u32,
    size: Option<(i32, i32)>,
    session: Session<Screencast>,
    _proxy: Screencast,
}

impl Drop for PortalSession {
    fn drop(&mut self) {
        // Tell the portal we are done, so xdph stops the screencopy right away.
        if let Err(e) = portal_runtime().block_on(self.session.close()) {
            warn!("Closing portal session failed: {e}");
        }
    }
}

fn token_path(file: &str) -> Option<std::path::PathBuf> {
    dirs::config_dir().map(|d| d.join("weylus").join(file))
}

fn open_session(capture_cursor: bool, token_file: &str) -> Result<PortalSession, Box<dyn Error>> {
    let rt = portal_runtime();
    let token = token_path(token_file).and_then(|p| std::fs::read_to_string(p).ok());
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
    if let (Some(t), Some(p)) = (new_token, token_path(token_file)) {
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
        session,
        _proxy: proxy,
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
    src: gst::Element,
    sink: AppSink,
    params: EncodeParams,
    codec: Codec,
    /// Source size the pipeline was built for.
    native: (usize, usize),
    last_frame: Instant,
    /// Buffers out of pipewiresrc and into the encoder, logged at debug every 2 s.
    probe: Arc<[AtomicU32; 2]>,
    probe_since: Instant,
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
    /// Hyprland output being captured, when known (the virtual display); used to spot mode changes.
    output: Option<String>,
}

impl PortalRecorder {
    fn new(session: PortalSession, output: Option<String>) -> Result<Self, Box<dyn Error>> {
        gst::init()?;
        Ok(Self {
            running: None,
            broken: vec![],
            session,
            output,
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
        // Pace at the source: ask the compositor for at most `fps` in the PipeWire format, so
        // excess frames are never captured; NVENC's rate control then budgets from this
        // max-framerate (PipeWire's own rate is a variable 0/1). Measured on a 90 Hz output: no
        // drops, p99 12.6 ms. videorate as the limiter dropped ~10% of frames on timestamp jitter
        // in every mode tried, so it is not used.
        // shortcut: xdph paces roughly below the output refresh (45 asked -> ~57 delivered); add
        // a credit-based pad-probe pacer if a hard cap under the refresh is ever needed.
        let rate = if params.fps > 0 {
            format!("video/x-raw(ANY),max-framerate={}/1 ! ", params.fps)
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
            "pipewiresrc name=src fd={fd} path={node} always-copy=false do-timestamp=true ! {rate}\
             queue name=q leaky=downstream max-size-buffers=1 max-size-bytes=0 max-size-time=0 ! \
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
        let src = pipeline.by_name("src").ok_or("pipewiresrc missing")?;
        let probe: Arc<[AtomicU32; 2]> = Default::default();
        for (i, el) in [src.clone(), pipeline.by_name("q").unwrap()]
            .into_iter()
            .enumerate()
        {
            let p = probe.clone();
            el.static_pad("src")
                .unwrap()
                .add_probe(gst::PadProbeType::BUFFER, move |_, _| {
                    p[i].fetch_add(1, Relaxed);
                    gst::PadProbeReturn::Ok
                });
        }
        let running = Running {
            probe,
            probe_since: Instant::now(),
            pipeline,
            src,
            sink,
            params: *params,
            codec,
            native,
            last_frame: Instant::now(),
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
        let running = self.running.as_mut().unwrap();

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
            // The source changing size mid-stream (e.g. the virtual display's mode set from the
            // tablet) wedges the GL/NVENC chain with no error. A quiet second is normal on a
            // static screen, so only rebuild when PipeWire now delivers a different size.
            if running.last_frame.elapsed() > Duration::from_secs(1) {
                running.last_frame = Instant::now();
                // The wedged pipeline never renegotiates, so ask Hyprland for the output's real
                // size; the source pad's caps are the fallback for a picker-chosen monitor.
                let size = match &self.output {
                    Some(name) => hypr_monitors()
                        .into_iter()
                        .find(|m| &m.name == name)
                        .map(|m| (m.px_w as i32, m.px_h as i32)),
                    None => running
                        .src
                        .static_pad("src")
                        .and_then(|p| p.current_caps())
                        .and_then(|c| {
                            let s = c.structure(0)?;
                            Some((s.get::<i32>("width").ok()?, s.get::<i32>("height").ok()?))
                        }),
                };
                if let Some((w, h)) = size {
                    if (w.max(2) as usize, h.max(2) as usize) != running.native {
                        info!("Source is now {w}x{h}; rebuilding the video pipeline");
                        self.session.size = Some((w, h));
                        self.running = None;
                    }
                }
            }
            return Ok(None);
        };
        running.last_frame = Instant::now();
        if running.probe_since.elapsed() >= Duration::from_secs(2) {
            let t = running.probe_since.elapsed().as_secs_f64();
            let [a, b] = &*running.probe;
            debug!(
                "pipewire: {:.1} fps, into encoder: {:.1} fps",
                a.swap(0, Relaxed) as f64 / t,
                b.swap(0, Relaxed) as f64 / t
            );
            running.probe_since = Instant::now();
        }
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
    /// `WEYLUS_TEST_OUTPUT=WEYLUS-1` captures the virtual display instead (pick it once).
    /// Each codec's stream is written to `$TMPDIR/weylus-live-<codec>.mp4` and decoded by ffprobe.
    #[test]
    #[ignore]
    fn live_capture_encodes_both_codecs() {
        use crate::capturable::Capturable;
        use crate::video::{EncodeParams, VideoEncoder};
        use std::io::Write;
        use std::time::{Duration, Instant};

        let cap = match std::env::var("WEYLUS_TEST_OUTPUT") {
            Ok(o) => super::PortalCapturable::for_output(&o),
            Err(_) => super::PortalCapturable::new(),
        };
        let mut rec = cap.recorder(true).expect("portal session");
        for hevc in [false, true] {
            let params = EncodeParams {
                hevc,
                usb_link: true,
                max_width: 4096,
                max_height: 2160,
                fps: std::env::var("WEYLUS_TEST_FPS")
                    .ok()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(60),
            };
            let mut gaps: Vec<Duration> = vec![];
            let path = std::env::temp_dir().join(format!("weylus-live-{hevc}.mp4"));
            let file = std::rc::Rc::new(std::cell::RefCell::new(
                std::fs::File::create(&path).unwrap(),
            ));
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
                    gaps.push(last.elapsed());
                }
                last = Instant::now();
                if enc.is_none() {
                    assert!(f.keyframe, "first frame must be an IDR");
                    let (b, file) = (bytes.clone(), file.clone());
                    enc = Some(VideoEncoder::new(&f, move |d| {
                        b.set(b.get() + d.len());
                        file.borrow_mut().write_all(d).unwrap();
                    }));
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
            gaps.sort();
            if !gaps.is_empty() {
                let pct = |p: f64| gaps[((gaps.len() - 1) as f64 * p) as usize];
                println!(
                    "frame interval: p50 {:?}, p99 {:?} ({params:?})",
                    pct(0.5),
                    pct(0.99)
                );
            }
            assert!(frames > 0 && bytes.get() > 0);
            drop(enc);
            // An independent decoder must read every frame back.
            let probe = std::process::Command::new("ffprobe")
                .args(["-v", "error", "-count_frames", "-select_streams", "v:0"])
                .args([
                    "-show_entries",
                    "stream=codec_name,width,height,nb_read_frames",
                ])
                .args(["-of", "csv=p=0"])
                .arg(&path)
                .output()
                .expect("ffprobe");
            let out = String::from_utf8_lossy(&probe.stdout);
            let err = String::from_utf8_lossy(&probe.stderr);
            println!("ffprobe {}: {} {}", path.display(), out.trim(), err.trim());
            assert!(
                probe.status.success() && err.trim().is_empty(),
                "decode errors"
            );
            let decoded: usize = out.trim().rsplit(',').next().unwrap().parse().unwrap();
            assert_eq!(decoded, frames, "every muxed frame must decode");
        }
    }
}

#[cfg(test)]
mod teardown_tests {
    /// A second client must get a fresh session after the first one is torn down.
    /// `cargo test --lib portal_sessions_back_to_back -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn portal_sessions_back_to_back() {
        use crate::capturable::Capturable;
        use crate::video::EncodeParams;
        use std::time::{Duration, Instant};
        let params = EncodeParams {
            hevc: false,
            usb_link: true,
            max_width: 4096,
            max_height: 2160,
            fps: 60,
        };
        let cap = super::PortalCapturable::new();
        for round in 0..3 {
            let t = Instant::now();
            let mut rec = cap.recorder(true).expect("portal session");
            let opened = t.elapsed();
            let mut frames = 0;
            while frames < 30 && t.elapsed() < Duration::from_secs(10) {
                if rec
                    .capture_encoded(Duration::from_millis(100), &params)
                    .unwrap()
                    .is_some()
                {
                    frames += 1;
                }
            }
            let t_drop = Instant::now();
            drop(rec);
            println!(
                "round {round}: open {opened:?}, {frames} frames, drop {:?}",
                t_drop.elapsed()
            );
            assert!(frames > 0);
        }
    }
}
