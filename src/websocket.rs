use fastwebsockets::{FragmentCollectorRead, Frame, OpCode, WebSocket, WebSocketError};
use hyper::upgrade::Upgraded;
use hyper_util::rt::TokioIo;
use std::convert::Infallible;
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{mpsc, Arc};
use std::thread::{spawn, JoinHandle};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::channel;
use tracing::{debug, error, trace, warn};

use crate::capturable::{get_capturables, Capturable, Recorder};
#[allow(unused_imports)]
use crate::input::device::{InputDevice, InputDeviceType};
use crate::protocol::{
    ClientConfiguration, KeyboardEvent, MessageInbound, MessageOutbound, PointerEvent,
    WeylusReceiver, WeylusSender, WheelEvent,
};

use crate::profile::{ClientSettings, ProfileStore};
use crate::video::{EncoderOptions, VideoEncoder};

/// Connected clients. A live settings reload connects the new socket before the old one finishes
/// closing, so only the last client to leave may re-arm the cursor barrier.
static ACTIVE_CLIENTS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// One streaming device. A drop guard, so a panicking client is still counted out.
struct ActiveClient;

impl ActiveClient {
    fn new() -> Self {
        ACTIVE_CLIENTS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        crate::virtual_display::release_cursor();
        Self
    }
}

impl Drop for ActiveClient {
    fn drop(&mut self) {
        // Last device disconnected: re-arm the cursor barrier so nothing wanders onto the blank
        // virtual display until a device connects again.
        if ACTIVE_CLIENTS.fetch_sub(1, std::sync::atomic::Ordering::SeqCst) == 1 {
            crate::virtual_display::lock_out_cursor();
        }
    }
}

const EFFECTIVE_INFINITY: Duration = Duration::from_secs(3600 * 24 * 365 * 200);

/// Time between two frames. The rate comes from the client; 0 or less means "no frames", and the
/// clamp keeps extreme values from overflowing `Duration` or removing the frame cap.
fn frame_interval(frame_rate: f64) -> Duration {
    if frame_rate > 0.0 {
        Duration::from_secs_f64((1.0 / frame_rate).clamp(0.001, EFFECTIVE_INFINITY.as_secs_f64()))
    } else {
        EFFECTIVE_INFINITY
    }
}

struct VideoConfig {
    capturable: Box<dyn Capturable>,
    capture_cursor: bool,
    max_width: usize,
    max_height: usize,
    frame_rate: f64,
    /// Encode HEVC for this session (negotiated per-client via Config.codec).
    hevc: bool,
    /// Encode with USB link profile (steady high bitrate, adaptive off).
    usb_link: bool,
}

enum VideoCommands {
    Start(VideoConfig),
    Pause,
    Resume,
    Restart,
}

fn send_message<S>(sender: &mut S, message: MessageOutbound)
where
    S: WeylusSender,
{
    if let Err(err) = sender.send_message(message) {
        warn!("Failed to send message to client: {err}");
    }
}

pub struct WeylusClientHandler<S, R, FnUInput> {
    sender: S,
    receiver: Option<R>,
    video_sender: mpsc::Sender<VideoCommands>,
    input_device: Option<Box<dyn InputDevice>>,
    capturables: Vec<Box<dyn Capturable>>,
    #[allow(dead_code)]
    on_uinput_inaccessible: FnUInput,
    on_profile_saved: Box<dyn Fn(String) + Send>,
    config: WeylusClientConfig,
    #[cfg(target_os = "linux")]
    capture_cursor: bool,
    client_name: Option<String>,
    video_thread: JoinHandle<()>,
    #[cfg(feature = "instrumentation")]
    metrics: Arc<crate::metrics::Metrics>,
}

#[derive(Clone, Copy)]
pub struct WeylusClientConfig {
    pub encoder_options: EncoderOptions,
    /// The peer is on loopback, which includes clients on the USB reverse tunnel.
    pub local_peer: bool,
    #[cfg(target_os = "linux")]
    pub wayland_support: bool,
}

impl<S, R, FnUInput> WeylusClientHandler<S, R, FnUInput> {
    pub fn new(
        sender: S,
        receiver: R,
        on_uinput_inaccessible: FnUInput,
        on_profile_saved: Box<dyn Fn(String) + Send>,
        config: WeylusClientConfig,
    ) -> Self
    where
        R: WeylusReceiver,
        S: WeylusSender + Clone + Send + Sync + 'static,
    {
        let (video_sender, video_receiver) = mpsc::channel::<VideoCommands>();
        #[cfg(feature = "instrumentation")]
        let metrics = Arc::new(crate::metrics::Metrics::new());
        let video_thread = {
            let sender = sender.clone();
            #[cfg(feature = "instrumentation")]
            let metrics = metrics.clone();
            // offload creating the videostream to another thread to avoid blocking the thread that
            // is receiving messages from the websocket
            spawn(move || {
                handle_video(
                    video_receiver,
                    sender,
                    config.encoder_options,
                    #[cfg(feature = "instrumentation")]
                    metrics,
                )
            })
        };

        Self {
            sender,
            receiver: Some(receiver),
            video_sender,
            input_device: None,
            capturables: vec![],
            on_uinput_inaccessible,
            on_profile_saved,
            config,
            #[cfg(target_os = "linux")]
            capture_cursor: false,
            client_name: None,
            video_thread,
            #[cfg(feature = "instrumentation")]
            metrics,
        }
    }

    pub fn run(mut self)
    where
        R: WeylusReceiver,
        S: WeylusSender + Clone + Send + Sync + 'static,
        FnUInput: Fn(),
    {
        // A device is now streaming: let the cursor reach the virtual display again.
        let active = ActiveClient::new();
        for message in self.receiver.take().unwrap() {
            match message {
                Ok(message) => {
                    trace!("Received message: {message:?}");
                    match message {
                        MessageInbound::PointerEvent(event) => self.process_pointer_event(&event),
                        MessageInbound::WheelEvent(event) => self.process_wheel_event(&event),
                        MessageInbound::KeyboardEvent(event) => self.process_keyboard_event(&event),
                        MessageInbound::GetCapturableList => self.send_capturable_list(),
                        MessageInbound::Config(config) => self.update_config(config),
                        MessageInbound::PauseVideo => {
                            self.video_sender.send(VideoCommands::Pause).unwrap()
                        }
                        MessageInbound::ResumeVideo => {
                            self.video_sender.send(VideoCommands::Resume).unwrap()
                        }
                        MessageInbound::RestartVideo => {
                            self.video_sender.send(VideoCommands::Restart).unwrap()
                        }
                        MessageInbound::Ping(ts) => self.send_message(MessageOutbound::Pong(ts)),
                        // Client perf report (BUILD-SPEC D12): only recorded under the
                        // `instrumentation` feature; a cheap no-op otherwise (see protocol.rs).
                        MessageInbound::ClientMetrics(_report) => {
                            #[cfg(feature = "instrumentation")]
                            self.metrics.record_client(_report);
                        }
                        MessageInbound::ClientSettings(settings) => {
                            self.save_client_settings(settings)
                        }
                        #[cfg(not(target_os = "linux"))]
                        MessageInbound::ChooseCustomInputAreas => {
                            warn!("Custom input areas are only supported on Linux.")
                        }
                        #[cfg(target_os = "linux")]
                        MessageInbound::ChooseCustomInputAreas => {
                            let (sender, receiver) = std::sync::mpsc::channel();
                            crate::input_area::get_input_area(sender);
                            let mut sender = self.sender.clone();
                            spawn(move || {
                                while let Ok(areas) = receiver.recv() {
                                    send_message(
                                        &mut sender,
                                        MessageOutbound::CustomInputAreas(areas),
                                    );
                                }
                            });
                        }
                    }
                }
                Err(err) => {
                    warn!("Failed to read message {err}!");
                    self.send_message(MessageOutbound::Error(
                        "Failed to read message!".to_string(),
                    ));
                }
            }
        }

        drop(active);

        drop(self.video_sender);
        if let Err(err) = self.video_thread.join() {
            warn!("Failed to join video thread: {err:?}");
        }
    }

    fn send_message(&mut self, message: MessageOutbound)
    where
        S: WeylusSender,
    {
        send_message(&mut self.sender, message)
    }

    /// Saves a tablet's panel settings. LAN peers are refused, because the serial they send is
    /// unauthenticated and would let them rewrite another device's profile.
    fn save_client_settings(&mut self, settings: ClientSettings)
    where
        S: WeylusSender,
    {
        if !self.config.local_peer {
            warn!("Refused client settings from a non-local peer.");
            return;
        }
        let Some(profile) = ProfileStore::load(&settings.serial).with_client_settings(&settings)
        else {
            self.send_message(MessageOutbound::ConfigError(
                "Settings are out of range!".to_string(),
            ));
            return;
        };
        match ProfileStore::save(&settings.serial, &profile) {
            Ok(()) => (self.on_profile_saved)(settings.serial),
            Err(err) => warn!("Failed to save client settings: {err}"),
        }
    }

    fn process_wheel_event(&mut self, event: &WheelEvent) {
        match &mut self.input_device {
            Some(i) => i.send_wheel_event(event),
            None => warn!("Input device is not initalized, can not process WheelEvent!"),
        }
    }

    fn process_pointer_event(&mut self, event: &PointerEvent) {
        if self.input_device.is_some() {
            self.input_device
                .as_mut()
                .unwrap()
                .send_pointer_event(event)
        } else {
            warn!("Input device is not initalized, can not process PointerEvent!");
        }
    }

    fn process_keyboard_event(&mut self, event: &KeyboardEvent) {
        if self.input_device.is_some() {
            self.input_device
                .as_mut()
                .unwrap()
                .send_keyboard_event(event)
        } else {
            warn!("Input device is not initalized, can not process KeyboardEvent!");
        }
    }

    fn send_capturable_list(&mut self)
    where
        S: WeylusSender,
    {
        let mut windows = Vec::<String>::new();
        self.capturables = get_capturables();
        self.capturables.iter().for_each(|c| {
            windows.push(c.name());
        });
        self.send_message(MessageOutbound::CapturableList(windows));
    }

    fn update_config(&mut self, config: ClientConfiguration)
    where
        S: WeylusSender,
        FnUInput: Fn(),
    {
        #[allow(unused_variables)]
        let client_name_changed = if self.client_name != config.client_name {
            self.client_name = config.client_name;
            true
        } else {
            false
        };
        if self.capturables.is_empty() {
            self.capturables = get_capturables();
        }
        if config.capturable_id < self.capturables.len() {
            let capturable = self.capturables[config.capturable_id].clone();

            #[cfg(target_os = "windows")]
            {
                let restore = config.restore_cursor.unwrap_or(true);
                if self.input_device.is_none() {
                    let mut win_input =
                        crate::input::windows_input::WindowsInput::new(capturable.clone());
                    win_input.set_restore_cursor(restore);
                    self.input_device = Some(Box::new(win_input));
                } else if let Some(d) = self.input_device.as_mut() {
                    d.set_capturable(capturable.clone());
                    d.set_restore_cursor(restore);
                }
            }
            #[cfg(target_os = "linux")]
            if self.input_device.is_none() {
                match crate::input::uinput_device::UInputDevice::new(
                    capturable.clone(),
                    &self.client_name,
                ) {
                    Ok(d) => self.input_device = Some(Box::new(d)),
                    Err(err) => {
                        warn!("uinput unavailable ({err}); input disabled");
                        (self.on_uinput_inaccessible)();
                    }
                }
            }
            #[cfg(not(target_os = "windows"))]
            {
                if self.input_device.is_none() {
                    self.input_device = Some(Box::new(
                        crate::input::dummy_device::DummyInputDevice::new(capturable.clone()),
                    ));
                } else if let Some(d) = self.input_device.as_mut() {
                    d.set_capturable(capturable.clone());
                }
            }

            // Auto-resolution (P2): set the Windows virtual monitor to the client's exact native panel
            // mode. Self-gating — a no-op if no virtual display is attached or the mode is
            // unchanged — so capturing a real display just leaves the idle virtual monitor alone.
            #[cfg(any(target_os = "windows", target_os = "linux"))]
            if let (Some(w), Some(h)) = (config.native_width, config.native_height) {
                if w > 0 && h > 0 {
                    // set_mode snaps the request to a clean advertisable mode (snap_mode).
                    let hz = config.native_refresh.filter(|r| *r > 0).unwrap_or(60);
                    if let crate::virtual_display::VirtualDisplayResult::Error(e) =
                        crate::virtual_display::set_mode(w, h, hz)
                    {
                        tracing::warn!("virtual display mode: {e}");
                    }
                }
            }

            let usb_link = config
                .usb_link
                .unwrap_or(self.config.encoder_options.usb_link);
            self.video_sender
                .send(VideoCommands::Start(VideoConfig {
                    capturable,
                    capture_cursor: config.capture_cursor,
                    max_width: config.max_width,
                    max_height: config.max_height,
                    frame_rate: config.frame_rate,
                    hevc: config.codec.as_deref() == Some("hevc"),
                    usb_link,
                }))
                .unwrap();
        } else {
            error!("Got invalid id for capturable: {}", config.capturable_id);
            self.send_message(MessageOutbound::ConfigError(
                "Invalid id for capturable!".to_string(),
            ));
        }
    }
}

fn handle_video<S: WeylusSender + Clone + 'static>(
    receiver: mpsc::Receiver<VideoCommands>,
    mut sender: S,
    mut encoder_options: EncoderOptions,
    #[cfg(feature = "instrumentation")] metrics: Arc<crate::metrics::Metrics>,
) {
    #[cfg(target_os = "windows")]
    let _win_timer = WinTimerGuard::new();

    // How long a single event-driven capture may block waiting for the desktop to change.
    // Bounds the idle wake-up rate on a static screen (≈10 Hz → ~0% CPU) and the worst-case
    // latency for servicing a pause/config command while nothing is moving.
    const CAPTURE_BLOCK: Duration = Duration::from_millis(100);
    // Drop-don't-buffer backpressure threshold (see below).
    const MAX_QUEUED_MSGS: usize = 4;

    let mut recorder: Option<Box<dyn Recorder>> = None;
    let mut video_encoder: Option<Box<VideoEncoder>> = None;
    // Bytes emitted by the encoder's write callback since the last frame. Lives as long
    // as the encoder (the closure holds a clone), so it survives loop iterations that
    // reuse the encoder. Reset to 0 before each `encode()`. Feature-gated → vanishes off.
    #[cfg(feature = "instrumentation")]
    let frame_bytes = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));

    let mut max_width = 1920;
    let mut max_height = 1080;
    let mut frame_duration = EFFECTIVE_INFINITY;
    let mut next_deadline = Instant::now();
    let mut paused = false;
    let mut last_standby_sent: Option<bool> = None;
    // Zero-copy GPU path (docs/gpu-zero-copy-plan.md): true when the recorder shares a D3D11
    // device and no downscaling is needed, so we hand nvenc GPU textures instead of CPU pixels.
    // Decided on each Start; cleared if the zero-copy encoder fails to open (→ CPU fallback).
    #[allow(unused_mut)]
    let mut gpu_mode = false;
    // Linux: frames sent since `rate_since`, logged at debug level every 2 s.
    #[cfg(target_os = "linux")]
    let (mut rate_frames, mut rate_since) = (0u32, Instant::now());

    loop {
        // Wait for either a command or the next capture deadline. A plain timed recv sleeps in
        // the kernel — no busy-spin. On a static screen the blocking capture below (not this
        // wait) is what parks the thread, keeping CPU near zero. The `next_deadline` gate is the
        // frame-rate cap: capture never runs more often than `frame_duration`.
        let now = Instant::now();
        let wait = if paused || recorder.is_none() || frame_duration == EFFECTIVE_INFINITY {
            #[cfg(target_os = "windows")]
            if last_standby_sent == Some(true) {
                Duration::from_millis(500)
            } else {
                EFFECTIVE_INFINITY
            }
            #[cfg(not(target_os = "windows"))]
            EFFECTIVE_INFINITY
        } else if now >= next_deadline {
            Duration::ZERO
        } else {
            next_deadline - now
        };

        match receiver.recv_timeout(wait) {
            Ok(VideoCommands::Start(config)) => {
                // Honor the per-client negotiated codec or link quality mode. If either flipped,
                // drop the encoder so it's rebuilt for the new configuration.
                if encoder_options.hevc != config.hevc
                    || encoder_options.usb_link != config.usb_link
                {
                    encoder_options.hevc = config.hevc;
                    encoder_options.usb_link = config.usb_link;
                    video_encoder = None;
                }
                #[allow(unused_assignments)]
                {
                    // gstpipewire can not handle setting a pipeline's state to Null after another
                    // pipeline has been created and its state has been set to Play.
                    // This line makes sure that there always is only a single recorder and thus
                    // single pipeline in this thread by forcing rust to call the destructor of the
                    // current pipeline here, right before creating a new pipeline.
                    // See: https://gitlab.freedesktop.org/pipewire/pipewire/-/issues/986
                    //
                    // This shouldn't affect other Recorder trait objects.
                    recorder = None;
                }
                match config.capturable.recorder(config.capture_cursor) {
                    Ok(r) => {
                        recorder = Some(r);
                        max_width = config.max_width;
                        max_height = config.max_height;
                        send_message(&mut sender, MessageOutbound::ConfigOk);
                    }
                    Err(err) => {
                        warn!("Failed to init screen cast: {}!", err);
                        send_message(
                            &mut sender,
                            MessageOutbound::Error("Failed to init screen cast!".into()),
                        )
                    }
                }

                frame_duration = frame_interval(config.frame_rate);

                // Decide zero-copy eligibility: needs a shared D3D11 device and no downscale
                // (nvenc can't scale). The cursor is composited on the GPU (gpu_cursor shaders in
                // direct_dxgi), so capture_cursor does not force the CPU path.
                gpu_mode = std::env::var_os("WEYLUS_NO_ZEROCOPY").is_none()
                    && recorder.as_ref().map_or(false, |r| {
                        if r.d3d11_device().is_null() {
                            return false;
                        }
                        match r.native_size() {
                            Some((nw, nh)) if nw > 0 && nh > 0 => {
                                let scale = (max_width as f64 / nw as f64)
                                    .min(max_height as f64 / nh as f64);
                                scale >= 1.0
                            }
                            _ => false,
                        }
                    });

                // The cached encoder is keyed only on dimensions (check_size), not on which encode
                // path it was built for. When cursor-capture (or downscale) toggles gpu_mode at the
                // same resolution, a same-size encoder would wrongly survive — then we'd call
                // encode_d3d11() on a CPU encoder (fill_d3d11 errors → frozen frame) or encode() on a
                // zero-copy one (NV12 into a D3D11 nvenc → EINVAL). Drop it when the path flips.
                #[cfg(target_os = "windows")]
                if let Some(enc) = video_encoder.as_ref() {
                    if enc.is_zero_copy() != gpu_mode {
                        video_encoder = None;
                    }
                }

                next_deadline = Instant::now();
                continue;
            }
            Ok(VideoCommands::Pause) => {
                paused = true;
                continue;
            }
            Ok(VideoCommands::Resume) => {
                paused = false;
                next_deadline = Instant::now();
                continue;
            }
            Ok(VideoCommands::Restart) => {
                video_encoder = None;
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => return,
            // Deadline reached: fall through and capture the next frame.
            Err(RecvTimeoutError::Timeout) => {}
        }

        #[cfg(target_os = "windows")]
        {
            let standby = host_standby_active();
            if last_standby_sent != Some(standby) {
                last_standby_sent = Some(standby);
                send_message(&mut sender, MessageOutbound::HostStandby(standby));
            }
        }

        if paused {
            continue;
        }

        let recorder = match recorder.as_mut() {
            Some(r) => r,
            None => continue,
        };

        // Drop-don't-buffer backpressure: if the outbound link is backed up, skip this
        // frame entirely instead of capturing/encoding and queuing it. Dropping a whole
        // frame before encode keeps end-to-end latency bounded and every emitted fMP4
        // fragment intact (dropping mid-fragment bytes would desync the client's box
        // parser). ponytail: fixed threshold; make it adaptive if bursty links mis-drop.
        if sender.queued() > MAX_QUEUED_MSGS {
            trace!(
                "Outbound link backlogged ({} queued); dropping frame",
                sender.queued()
            );
            next_deadline = Instant::now() + frame_duration;
            continue;
        }

        // Linux: the recorder's pipeline already captured, scaled and encoded on the GPU. It
        // paces itself (videorate), so pull as soon as a frame is ready; when we stop pulling
        // (backlog above, or pause) its leaky queue drops raw frames, never encoded ones.
        #[cfg(target_os = "linux")]
        {
            let params = crate::video::EncodeParams {
                hevc: encoder_options.hevc,
                usb_link: encoder_options.usb_link,
                max_width,
                max_height,
                fps: (1.0 / frame_duration.as_secs_f64()).round() as u32,
            };
            let frame = match recorder.capture_encoded(CAPTURE_BLOCK, &params) {
                Ok(Some(f)) => f,
                Ok(None) => continue,
                Err(err) => {
                    warn!("Error capturing screen: {}", err);
                    next_deadline = Instant::now() + CAPTURE_BLOCK;
                    continue;
                }
            };
            next_deadline = Instant::now();
            if !video_encoder.as_ref().map_or(false, |e| e.matches(&frame)) {
                // A fresh fMP4 stream must open on an IDR carrying the parameter sets.
                if !frame.keyframe {
                    recorder.request_keyframe();
                    continue;
                }
                send_message(&mut sender, MessageOutbound::NewVideo);
                let mut sender = sender.clone();
                video_encoder = Some(VideoEncoder::new(&frame, move |data| {
                    if let Err(err) = sender.send_video(data) {
                        warn!("Failed to send video frame: {err}!");
                    }
                }));
            }
            video_encoder.as_mut().unwrap().push(&frame);
            rate_frames += 1;
            if rate_since.elapsed() >= Duration::from_secs(2) {
                debug!(
                    "video out: {:.1} fps, {}x{} {:?}",
                    rate_frames as f64 / rate_since.elapsed().as_secs_f64(),
                    frame.width,
                    frame.height,
                    frame.codec
                );
                (rate_frames, rate_since) = (0, Instant::now());
            }
            #[cfg(feature = "instrumentation")]
            {
                metrics.record_encode(0.0, frame.data.len(), 0);
                if let Some(host) = metrics.maybe_flush() {
                    send_message(&mut sender, MessageOutbound::HostMetrics(host));
                }
            }
            continue;
        }

        // Zero-copy GPU path: capture straight into a D3D11 texture and hand it to nvenc — no CPU
        // colour conversion, no system-memory copy. Same event-driven semantics (Ok(None) = no
        // change → skip). Falls back to the CPU path if the zero-copy encoder won't engage.
        #[cfg(target_os = "windows")]
        if gpu_mode {
            let gf = match recorder.capture_gpu(CAPTURE_BLOCK) {
                Ok(Some(gf)) => gf,
                Ok(None) => continue,
                Err(err) => {
                    warn!("Error capturing screen (gpu): {}", err);
                    continue;
                }
            };
            next_deadline = Instant::now() + frame_duration;
            let (w, h) = (gf.width, gf.height);
            if video_encoder.is_none() || !video_encoder.as_ref().unwrap().check_size(w, h, w, h) {
                send_message(&mut sender, MessageOutbound::NewVideo);
                let device = recorder.d3d11_device();
                let mut sender_cl = sender.clone();
                #[cfg(feature = "instrumentation")]
                let frame_bytes = frame_bytes.clone();
                let res = VideoEncoder::new(
                    w,
                    h,
                    w,
                    h,
                    move |data| {
                        #[cfg(feature = "instrumentation")]
                        frame_bytes.fetch_add(data.len(), std::sync::atomic::Ordering::Relaxed);
                        if let Err(err) = sender_cl.send_video(data) {
                            warn!("Failed to send video frame: {err}!");
                        }
                    },
                    encoder_options,
                    device,
                );
                match res {
                    Ok(enc) => {
                        // If zero-copy didn't actually engage, drop to the CPU path so we still
                        // stream (the CPU path consumes pixels, not a texture).
                        if !enc.is_zero_copy() {
                            warn!("Zero-copy D3D11 encoder unavailable; using CPU path");
                            gpu_mode = false;
                            video_encoder = None;
                            continue;
                        }
                        video_encoder = Some(enc);
                    }
                    Err(e) => {
                        warn!("{}", e);
                        gpu_mode = false;
                        video_encoder = None;
                        continue;
                    }
                }
            }
            let video_encoder = video_encoder.as_mut().unwrap();
            #[cfg(feature = "instrumentation")]
            frame_bytes.store(0, std::sync::atomic::Ordering::Relaxed);
            #[cfg(feature = "instrumentation")]
            let encode_start = Instant::now();
            video_encoder.encode_d3d11(gf.texture, gf.subresource);
            #[cfg(feature = "instrumentation")]
            {
                let encode_ms = encode_start.elapsed().as_secs_f64() * 1000.0;
                let bytes = frame_bytes.load(std::sync::atomic::Ordering::Relaxed);
                metrics.record_encode(encode_ms, bytes, 0);
                if let Some(host) = metrics.maybe_flush() {
                    send_message(&mut sender, MessageOutbound::HostMetrics(host));
                }
            }
            continue;
        }

        #[cfg(not(target_os = "linux"))]
        {
            // Event-driven capture: block up to CAPTURE_BLOCK for a *real* change. `Ok(None)` means
            // nothing changed within the window → skip encode/send entirely. This is the core win:
            // a static desktop costs one cheap blocking DXGI call, not a full re-encode per tick.
            let pixel_data = match recorder.capture_changed(CAPTURE_BLOCK) {
                Ok(Some(px)) => px,
                Ok(None) => continue,
                Err(err) => {
                    warn!("Error capturing screen: {}", err);
                    continue;
                }
            };
            next_deadline = Instant::now() + frame_duration;

            {
                let (width_in, height_in) = pixel_data.size();
                let scale =
                    (max_width as f64 / width_in as f64).min(max_height as f64 / height_in as f64);
                // Allow up to 4K+ native resolutions (4096x2560)
                let scale_max = (4096.0 / width_in as f64).min(2560.0 / height_in as f64);
                let scale = scale.min(scale_max);
                let mut width_out = width_in;
                let mut height_out = height_in;
                if scale < 1.0 {
                    width_out = (width_out as f64 * scale) as usize;
                    height_out = (height_out as f64 * scale) as usize;
                }
                width_out -= width_out % 2;
                height_out -= height_out % 2;
                width_out = width_out.max(2);
                height_out = height_out.max(2);
                // video encoder is not setup or setup for encoding the wrong size: restart it
                if video_encoder.is_none()
                    || !video_encoder
                        .as_ref()
                        .unwrap()
                        .check_size(width_in, height_in, width_out, height_out)
                {
                    send_message(&mut sender, MessageOutbound::NewVideo);
                    let mut sender = sender.clone();
                    #[cfg(feature = "instrumentation")]
                    let frame_bytes = frame_bytes.clone();
                    let res = VideoEncoder::new(
                        width_in,
                        height_in,
                        width_out,
                        height_out,
                        move |data| {
                            #[cfg(feature = "instrumentation")]
                            frame_bytes.fetch_add(data.len(), std::sync::atomic::Ordering::Relaxed);
                            if let Err(err) = sender.send_video(data) {
                                warn!("Failed to send video frame: {err}!");
                            }
                        },
                        encoder_options,
                        std::ptr::null_mut(), // CPU path: no shared D3D11 device
                    );
                    match res {
                        Ok(r) => video_encoder = Some(r),
                        Err(e) => {
                            warn!("{}", e);
                            continue;
                        }
                    };
                }
                let video_encoder = video_encoder.as_mut().unwrap();
                #[cfg(feature = "instrumentation")]
                frame_bytes.store(0, std::sync::atomic::Ordering::Relaxed);
                #[cfg(feature = "instrumentation")]
                let encode_start = Instant::now();
                video_encoder.encode(pixel_data);
                #[cfg(feature = "instrumentation")]
                {
                    let encode_ms = encode_start.elapsed().as_secs_f64() * 1000.0;
                    let bytes = frame_bytes.load(std::sync::atomic::Ordering::Relaxed);
                    metrics.record_encode(encode_ms, bytes, 0);
                    if let Some(host) = metrics.maybe_flush() {
                        send_message(&mut sender, MessageOutbound::HostMetrics(host));
                    }
                }
            }
        }
    }
}

pub struct WsWeylusReceiver {
    recv: tokio::sync::mpsc::Receiver<MessageInbound>,
}

impl Iterator for WsWeylusReceiver {
    type Item = Result<MessageInbound, Infallible>;

    fn next(&mut self) -> Option<Self::Item> {
        self.recv.blocking_recv().map(Ok)
    }
}

impl WeylusReceiver for WsWeylusReceiver {
    type Error = Infallible;
}

pub enum WsMessage {
    Frame(Frame<'static>),
    Video(bytes::Bytes),
    MessageOutbound(MessageOutbound),
}

unsafe impl Send for WsMessage {}

#[derive(Clone)]
pub struct WsWeylusSender {
    sender: tokio::sync::mpsc::Sender<WsMessage>,
}

impl WeylusSender for WsWeylusSender {
    type Error = tokio::sync::mpsc::error::SendError<WsMessage>;

    fn send_message(&mut self, message: MessageOutbound) -> Result<(), Self::Error> {
        self.sender
            .blocking_send(WsMessage::MessageOutbound(message))
    }

    fn send_video(&mut self, bytes: &[u8]) -> Result<(), Self::Error> {
        self.sender
            .blocking_send(WsMessage::Video(bytes::Bytes::copy_from_slice(bytes)))
    }

    fn queued(&self) -> usize {
        self.sender.max_capacity() - self.sender.capacity()
    }
}

pub fn weylus_websocket_channel(
    websocket: WebSocket<TokioIo<Upgraded>>,
    semaphore_shutdown: Arc<tokio::sync::Semaphore>,
) -> (WsWeylusSender, WsWeylusReceiver) {
    let (rx, mut tx) = websocket.split(|ws| tokio::io::split(ws));

    let mut rx = FragmentCollectorRead::new(rx);

    let (sender_inbound, receiver_inbound) = channel::<MessageInbound>(128);
    let (sender_outbound, mut receiver_outbound) = channel::<WsMessage>(512);

    {
        let sender_outbound = sender_outbound.clone();
        tokio::spawn(async move {
            let mut send_fn = |frame| async {
                if let Err(err) = sender_outbound.send(WsMessage::Frame(frame)).await {
                    warn!("Failed to send websocket frame while receiving fragmented frame: {err}.")
                };
                Ok(())
            };

            loop {
                let fut = rx.read_frame::<_, WebSocketError>(&mut send_fn);

                let frame = tokio::select! {
                    _ = semaphore_shutdown.acquire() => break,
                    frame = fut => match frame {
                        Ok(frame) => frame,
                        Err(err) => {
                            warn!("Invalid websocket frame: {err}.");
                            break;
                        },
                    },
                };
                match frame.opcode {
                    OpCode::Close => break,
                    OpCode::Text => match serde_json::from_slice(&frame.payload) {
                        Ok(msg) => {
                            if let Err(err) = sender_inbound.send(msg).await {
                                warn!("Failed to forward inbound message to WeylusClientHandler: {err}.");
                                // The handler is gone: close, so the client reconnects.
                                break;
                            }
                        }
                        Err(err) => warn!("Failed to parse message: {err}"),
                    },
                    _ => {}
                }
            }
        });
    }

    tokio::spawn(async move {
        loop {
            let msg = if let Some(msg) = receiver_outbound.recv().await {
                msg
            } else {
                break;
            };

            match msg {
                WsMessage::Frame(frame) => {
                    if let Err(err) = tx.write_frame(frame).await {
                        if let WebSocketError::ConnectionClosed = err {
                            break;
                        }
                        warn!("Failed to send frame: {err}");
                    }
                }
                WsMessage::Video(data) => {
                    if let Err(err) = tx
                        .write_frame(Frame::binary(fastwebsockets::Payload::Borrowed(&data)))
                        .await
                    {
                        if let WebSocketError::ConnectionClosed = err {
                            break;
                        }
                        warn!("Failed to send video frame: {err}");
                    }
                }
                WsMessage::MessageOutbound(msg) => {
                    let json_string = serde_json::to_string(&msg).unwrap();
                    let data = json_string.as_bytes();
                    if let Err(err) = tx.write_frame(Frame::text(data.into())).await {
                        if let WebSocketError::ConnectionClosed = err {
                            break;
                        }
                        warn!("Failed to send outbound message: {err}");
                    }
                }
            }
        }
    });

    (
        WsWeylusSender {
            sender: sender_outbound,
        },
        WsWeylusReceiver {
            recv: receiver_inbound,
        },
    )
}

#[cfg(test)]
mod backpressure_tests {
    use super::*;

    #[test]
    fn frame_interval_survives_any_client_value() {
        assert_eq!(frame_interval(50.0), Duration::from_millis(20));
        for rate in [0.0, -1.0, f64::NAN, 1e-20, 1e-320] {
            assert_eq!(frame_interval(rate), EFFECTIVE_INFINITY, "{rate}");
        }
        assert_eq!(frame_interval(f64::INFINITY), Duration::from_millis(1));
    }
    use crate::protocol::MessageOutbound;

    // Guards the drop-don't-buffer signal: queued() must rise as messages back up (easy to get
    // `max_capacity - capacity` inverted). try_send keeps this sync — no runtime needed.
    #[test]
    fn queued_reflects_channel_backlog() {
        let (tx, _rx) = tokio::sync::mpsc::channel::<WsMessage>(4);
        let sender = WsWeylusSender { sender: tx };
        assert_eq!(sender.queued(), 0);
        sender
            .sender
            .try_send(WsMessage::MessageOutbound(MessageOutbound::NewVideo))
            .unwrap();
        sender
            .sender
            .try_send(WsMessage::MessageOutbound(MessageOutbound::NewVideo))
            .unwrap();
        assert_eq!(sender.queued(), 2);
    }
}

#[cfg(target_os = "windows")]
static HOST_STANDBY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Starts a single process-wide Windows power-event watcher (suspend/resume + display off/on)
/// and returns the current standby state.
#[cfg(target_os = "windows")]
fn host_standby_active() -> bool {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        std::thread::spawn(|| unsafe {
            use std::mem::{size_of, zeroed};
            use std::ptr;
            use std::sync::atomic::Ordering;
            use winapi::shared::guiddef::GUID;
            use winapi::shared::minwindef::{LPARAM, LRESULT, UINT, WPARAM};
            use winapi::shared::windef::HWND;
            use winapi::um::libloaderapi::GetModuleHandleW;
            use winapi::um::winuser::{
                CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, RegisterClassW,
                TranslateMessage, HWND_MESSAGE, MSG, WNDCLASSW,
            };

            const WM_POWERBROADCAST: UINT = 0x0218;
            const PBT_APMSUSPEND: WPARAM = 0x0004;
            const PBT_APMRESUMESUSPEND: WPARAM = 0x0007;
            const PBT_APMRESUMEAUTOMATIC: WPARAM = 0x0012;
            const PBT_POWERSETTINGCHANGE: WPARAM = 0x8013;

            #[repr(C)]
            struct PowerBroadcastSetting {
                power_setting: GUID,
                data_length: u32,
                data: [u8; 1],
            }

            // GUID_CONSOLE_DISPLAY_STATE {6FE69556-704A-47A0-8F24-C28D936FDA47}
            const GUID_CONSOLE_DISPLAY_STATE: GUID = GUID {
                Data1: 0x6FE6_9556,
                Data2: 0x704A,
                Data3: 0x47A0,
                Data4: [0x8F, 0x24, 0xC2, 0x8D, 0x93, 0x6F, 0xDA, 0x47],
            };

            extern "system" {
                fn RegisterPowerSettingNotification(
                    h_recipient: HWND,
                    power_setting_guid: *const GUID,
                    flags: u32,
                ) -> *mut winapi::ctypes::c_void;
            }

            unsafe extern "system" fn wnd_proc(
                hwnd: HWND,
                msg: UINT,
                wparam: WPARAM,
                lparam: LPARAM,
            ) -> LRESULT {
                if msg == WM_POWERBROADCAST {
                    match wparam {
                        PBT_APMSUSPEND => HOST_STANDBY.store(true, Ordering::Relaxed),
                        PBT_APMRESUMESUSPEND | PBT_APMRESUMEAUTOMATIC => {
                            HOST_STANDBY.store(false, Ordering::Relaxed)
                        }
                        PBT_POWERSETTINGCHANGE if lparam != 0 => {
                            let pbs = &*(lparam as *const PowerBroadcastSetting);
                            if pbs.data_length >= 4 {
                                let state = *(pbs.data.as_ptr() as *const u32);
                                // 0 = display off, 1 = on, 2 = dimmed
                                HOST_STANDBY.store(state == 0, Ordering::Relaxed);
                            }
                        }
                        _ => {}
                    }
                    return 1;
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }

            let class_name: Vec<u16> = "WeylusPowerWatcher\0".encode_utf16().collect();
            let hinst = GetModuleHandleW(ptr::null());
            let mut wc: WNDCLASSW = zeroed();
            wc.lpfnWndProc = Some(wnd_proc);
            wc.hInstance = hinst;
            wc.lpszClassName = class_name.as_ptr();
            RegisterClassW(&wc);

            let hwnd = CreateWindowExW(
                0,
                class_name.as_ptr(),
                class_name.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                ptr::null_mut(),
                hinst,
                ptr::null_mut(),
            );
            if hwnd.is_null() {
                warn!("Failed to create power watcher window; host standby detection disabled.");
                return;
            }
            let _ = RegisterPowerSettingNotification(hwnd, &GUID_CONSOLE_DISPLAY_STATE, 0);

            let mut msg: MSG = zeroed();
            while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let _ = size_of::<PowerBroadcastSetting>();
        });
    });
    HOST_STANDBY.load(std::sync::atomic::Ordering::Relaxed)
}

#[cfg(target_os = "windows")]
struct WinTimerGuard;

#[cfg(target_os = "windows")]
impl WinTimerGuard {
    fn new() -> Self {
        #[link(name = "winmm")]
        extern "system" {
            fn timeBeginPeriod(uPeriod: u32) -> u32;
        }
        unsafe {
            timeBeginPeriod(1);
        }
        Self
    }
}

#[cfg(target_os = "windows")]
impl Drop for WinTimerGuard {
    fn drop(&mut self) {
        #[link(name = "winmm")]
        extern "system" {
            fn timeEndPeriod(uPeriod: u32) -> u32;
        }
        unsafe {
            timeEndPeriod(1);
        }
    }
}
