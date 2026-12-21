use serde::{Deserialize, Deserializer, Serialize};

#[derive(Serialize, Deserialize, Debug)]
pub struct ClientConfiguration {
    pub capturable_id: usize,
    pub capture_cursor: bool,
    pub max_width: usize,
    pub max_height: usize,
    pub client_name: Option<String>,
    pub frame_rate: f64,
    /// Negotiated video codec: "hevc" → NVENC HEVC (H.265), anything else / absent → H.264.
    /// The native MediaCodec client sends "hevc"; the WebView omits it. serde defaults a
    /// missing `Option` field to `None`, so the browser path stays H.264 with no wire change.
    #[serde(default)]
    pub codec: Option<String>,
    /// Link type / quality tuning: if true, optimizes the encoder for high-throughput USB loopback
    /// (steady high quality, adaptive downscaling OFF). Optional; defaults to None (host config fallback).
    #[serde(default)]
    pub usb_link: Option<bool>,
    /// Auto-resolution (P2): the native display mode the client wants the Windows virtual monitor
    /// set to. Distinct from `max_width`/`max_height`, which are the (possibly adaptive-shrunk)
    /// encode cap — these are the client's real panel mode. Optional; older/browser clients omit
    /// them (serde defaults to `None`) and the host then leaves the virtual display mode alone.
    #[serde(default)]
    pub native_width: Option<u32>,
    #[serde(default)]
    pub native_height: Option<u32>,
    #[serde(default)]
    pub native_refresh: Option<u32>,
    /// Restore host PC cursor position after touch/stylus interaction completes.
    /// Default is true (anchor cursor to previous location outside virtual monitor).
    #[serde(default)]
    pub restore_cursor: Option<bool>,
}

#[derive(Serialize, Deserialize, Debug)]
pub enum MessageInbound {
    PointerEvent(PointerEvent),
    WheelEvent(WheelEvent),
    KeyboardEvent(KeyboardEvent),
    GetCapturableList,
    Config(ClientConfiguration),
    PauseVideo,
    ResumeVideo,
    RestartVideo,
    ChooseCustomInputAreas,
    /// Client-originated round-trip probe; carries the client's own timestamp (ms) which
    /// the server echoes back verbatim in a `Pong` so the client can measure link latency.
    Ping(u64),
    /// Client-reported performance instrumentation (BUILD-SPEC D12).
    ///
    /// This variant is ALWAYS present (never feature-gated) so `protocol.rs` stays in
    /// lock-step with `ts/lib.ts` and deserialization never breaks. The host only
    /// *records/logs* the payload under `#[cfg(feature = "instrumentation")]`; when the
    /// feature is off, receiving it is a cheap no-op (the report is dropped). The client only
    /// *sends* it when `?perf=1` is present. See `src/metrics.rs` for the schema.
    ClientMetrics(ClientMetricsReport),
    /// Settings changed in the native client's panel. The host saves them to the device profile
    /// only for a loopback peer, which is how a USB-tunneled client arrives.
    ClientSettings(crate::profile::ClientSettings),
}

#[derive(Serialize, Deserialize, Debug)]
pub enum MessageOutbound {
    CapturableList(Vec<String>),
    NewVideo,
    ConfigOk,
    CustomInputAreas(CustomInputAreas),
    ConfigError(String),
    Error(String),
    /// Echo of a client `Ping` timestamp, used by the client to compute round-trip latency.
    Pong(u64),
    /// Compact host-side performance summary pushed back to the client ~once/sec so the
    /// perf HUD can show both sides of the pipeline (BUILD-SPEC D12).
    ///
    /// Like `ClientMetrics`, this variant is ALWAYS present so the wire protocol stays in
    /// sync with `ts/lib.ts`. It is only ever *populated/sent* under
    /// `#[cfg(feature = "instrumentation")]`; in the default build it is never constructed.
    /// The client tolerates never receiving it. See `src/metrics.rs` for the schema.
    HostMetrics(HostMetricsSummary),
    /// Sent when the host PC enters or exits standby (suspend / display off).
    HostStandby(bool),
}

/// Client-side performance numbers reported to the host (BUILD-SPEC D12 / "Measurement
/// schema"). Wire payload of `MessageInbound::ClientMetrics`. Kept here (not in the
/// feature-gated `metrics` module) so the protocol always compiles and stays in sync with
/// `ts/lib.ts`. `src/metrics.rs` folds this into the richer, transport-agnostic
/// `MetricsSample` for logging.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Default)]
pub struct ClientMetricsReport {
    /// Client wall-clock timestamp (ms, `Date.now()`), used to correlate with host stats.
    pub client_ts_ms: f64,
    /// Presented frames per second, from `requestVideoFrameCallback`.
    pub presented_fps: f64,
    /// 99th-percentile frame interval (ms) — the "constant" / stutter signal.
    pub p99_frame_ms: f64,
    /// Dropped-frame ratio in [0, 1], from `getVideoPlaybackQuality()`.
    pub dropped_ratio: f64,
    /// Round-trip / end-to-end latency estimate (ms); the client's current RTT.
    pub e2e_latency_ms: f64,
    /// MSE buffered-ahead seconds (buffer health).
    pub mse_buffer_s: f64,
}

/// Compact host-side performance summary pushed back to the client (BUILD-SPEC D12).
/// Wire payload of `MessageOutbound::HostMetrics`. Always present in the protocol; only
/// ever constructed under `#[cfg(feature = "metrics")]`.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Default)]
pub struct HostMetricsSummary {
    /// Host wall-clock timestamp (ms, unix epoch) for wall-clock-window correlation.
    pub host_ts_ms: f64,
    /// Capture/encode frames per second measured at the capture site.
    pub capture_fps: f64,
    /// Median per-frame encode duration (ms) over the last window.
    pub encode_ms_p50: f64,
    /// 99th-percentile per-frame encode duration (ms) over the last window.
    pub encode_ms_p99: f64,
    /// Encoder command-queue depth (pending frames waiting to be sent).
    pub queue_depth: u32,
    /// Mean bytes per emitted fMP4 fragment over the last window.
    pub bytes_per_frame: f64,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Default for Rect {
    fn default() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            w: 1.0,
            h: 1.0,
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Default)]
pub struct CustomInputAreas {
    pub mouse: Option<Rect>,
    pub touch: Option<Rect>,
    pub pen: Option<Rect>,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone, Copy)]
pub enum PointerType {
    #[serde(rename = "")]
    Unknown,
    #[serde(rename = "mouse")]
    Mouse,
    #[serde(rename = "pen")]
    Pen,
    #[serde(rename = "touch")]
    Touch,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone, Copy)]
pub enum PointerEventType {
    #[serde(rename = "pointerdown")]
    DOWN,
    #[serde(rename = "pointerup")]
    UP,
    #[serde(rename = "pointercancel")]
    CANCEL,
    #[serde(rename = "pointermove")]
    MOVE,
    #[serde(rename = "pointerover")]
    OVER,
    #[serde(rename = "pointerenter")]
    ENTER,
    #[serde(rename = "pointerleave")]
    LEAVE,
    #[serde(rename = "pointerout")]
    OUT,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone, Copy)]
pub enum KeyboardEventType {
    #[serde(rename = "down")]
    DOWN,
    #[serde(rename = "up")]
    UP,
    #[serde(rename = "repeat")]
    REPEAT,
}

#[derive(Serialize, Deserialize, Debug)]
pub enum KeyboardLocation {
    STANDARD,
    LEFT,
    RIGHT,
    NUMPAD,
}

fn location_from<'de, D: Deserializer<'de>>(deserializer: D) -> Result<KeyboardLocation, D::Error> {
    let code: u8 = Deserialize::deserialize(deserializer)?;
    match code {
        0 => Ok(KeyboardLocation::STANDARD),
        1 => Ok(KeyboardLocation::LEFT),
        2 => Ok(KeyboardLocation::RIGHT),
        3 => Ok(KeyboardLocation::NUMPAD),
        _ => Err(serde::de::Error::custom(
            "Failed to parse keyboard location code.",
        )),
    }
}

bitflags! {
    #[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone, Copy)]
    pub struct Button: u8 {
        const NONE = 0b0000_0000;
        const PRIMARY = 0b0000_0001;
        const SECONDARY = 0b0000_0010;
        const AUXILARY = 0b0000_0100;
        const FOURTH = 0b0000_1000;
        const FIFTH = 0b0001_0000;
        const ERASER = 0b0010_0000;
    }
}

fn button_from<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Button, D::Error> {
    let bits: u8 = Deserialize::deserialize(deserializer)?;
    Button::from_bits(bits).map_or(
        Err(serde::de::Error::custom("Failed to parse button code.")),
        Ok,
    )
}

#[derive(Serialize, Deserialize, Debug)]
pub struct KeyboardEvent {
    pub event_type: KeyboardEventType,
    pub code: String,
    pub key: String,
    #[serde(deserialize_with = "location_from")]
    pub location: KeyboardLocation,
    pub alt: bool,
    pub ctrl: bool,
    pub shift: bool,
    pub meta: bool,
}

#[derive(Serialize, Deserialize, Debug)]
pub struct PointerEvent {
    pub event_type: PointerEventType,
    pub pointer_id: i64,
    pub timestamp: u64,
    pub is_primary: bool,
    pub pointer_type: PointerType,
    #[serde(deserialize_with = "button_from")]
    pub button: Button,
    #[serde(deserialize_with = "button_from")]
    pub buttons: Button,
    pub x: f64,
    pub y: f64,
    // pub movement_x: f64,
    // pub movement_y: f64,
    pub pressure: f64,
    pub tilt_x: i32,
    pub tilt_y: i32,
    pub twist: i32,
    pub width: f64,
    pub height: f64,
}

#[derive(Serialize, Deserialize, Debug)]
pub struct WheelEvent {
    pub dx: i32,
    pub dy: i32,
    pub timestamp: u64,
}

pub trait WeylusSender {
    type Error: std::error::Error;
    fn send_message(&mut self, message: MessageOutbound) -> Result<(), Self::Error>;
    fn send_video(&mut self, bytes: &[u8]) -> Result<(), Self::Error>;
    /// Outbound messages queued but not yet written to the socket. Drives drop-don't-buffer
    /// backpressure in the video loop: when the link can't drain, the loop skips whole frames
    /// instead of queuing them, so latency stays bounded. Dropping must happen *before* encode —
    /// dropping mid-fragment bytes would desync the client's fMP4 box parser. Default 0 for a
    /// transport that never backs up.
    fn queued(&self) -> usize {
        0
    }
}

pub trait WeylusReceiver: Iterator<Item = Result<MessageInbound, Self::Error>> {
    type Error: std::error::Error;
}

#[cfg(test)]
mod tests {
    use super::*;

    // The whole codec-negotiation scheme rests on this: a browser Config omits `codec`, so it must
    // deserialize to None (→ H.264). The native client sends "hevc" (→ HEVC).
    #[test]
    fn config_codec_defaults_to_none() {
        let base = r#""capturable_id":0,"capture_cursor":false,"max_width":100,"max_height":100,"frame_rate":30.0"#;
        #[cfg(target_os = "linux")]
        let base = format!(r#""uinput_support":false,{base}"#);
        let no_codec: ClientConfiguration = serde_json::from_str(&format!("{{{base}}}")).unwrap();
        assert_eq!(no_codec.codec, None);
        let hevc: ClientConfiguration =
            serde_json::from_str(&format!(r#"{{{base},"codec":"hevc"}}"#)).unwrap();
        assert_eq!(hevc.codec.as_deref(), Some("hevc"));
        assert_eq!(no_codec.restore_cursor, None);

        let restore_true: ClientConfiguration =
            serde_json::from_str(&format!(r#"{{{base},"restore_cursor":true}}"#)).unwrap();
        assert_eq!(restore_true.restore_cursor, Some(true));
    }

    // ts/lib.ts reads this as `msg["HostStandby"]`.
    #[test]
    fn host_standby_wire_shape() {
        let json = serde_json::to_string(&MessageOutbound::HostStandby(true)).unwrap();
        assert_eq!(json, r#"{"HostStandby":true}"#);
    }
}
