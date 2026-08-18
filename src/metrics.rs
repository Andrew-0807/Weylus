//! Two-sided, correlated performance instrumentation (BUILD-SPEC "Instrumentation
//! module" / D12). Host-side counters (capture fps, per-frame encode time, encoder
//! queue depth, bytes/frame) are recorded here on the encode thread; client-side
//! numbers arrive via `MessageInbound::ClientMetrics` and are folded in so both sides
//! correlate by wall-clock window. Once per second the accumulated window is flushed:
//! a CSV row is appended to a per-session log under the config dir, and a compact
//! `HostMetricsSummary` is pushed back to the client so the perf HUD shows both sides.
//!
//! This whole module is gated behind `#[cfg(feature = "instrumentation")]`, so it
//! compiles to nothing in a release build — the hot-path hooks in `websocket.rs` are
//! likewise `cfg`-gated and vanish, giving true zero cost when the feature is off.
//!
//! The wire structs (`ClientMetricsReport`, `HostMetricsSummary`) live in
//! `protocol.rs` (always compiled, to stay in lock-step with `ts/lib.ts`); this
//! module only consumes/produces them.

use std::fs::File;
use std::io::Write;
use std::sync::Mutex;
use std::time::Instant;

use tracing::{info, warn};

use crate::protocol::{ClientMetricsReport, HostMetricsSummary};

/// Transport-agnostic measurement sample: the full row written per flush. Combines the
/// host-side window summary with the last client report so "change one variable, compare
/// runs" is a diff of two CSVs. Defined independent of *how* frames arrive (WebView today,
/// a hypothetical native path later) — the native path would feed the same `record_encode`
/// / `record_client` hooks.
#[derive(Debug, Clone, Copy, Default)]
pub struct MetricsSample {
    pub host: HostMetricsSummary,
    pub client: ClientMetricsReport,
}

struct Inner {
    /// Per-frame encode durations (ms) accumulated over the current window.
    encode_ms: Vec<f64>,
    /// Bytes emitted (sum of fMP4 fragment sizes) over the current window.
    bytes: u64,
    /// Frames emitted over the current window.
    frames: u32,
    /// Latest observed capture-loop backlog (see `queue_depth` note in `record_encode`).
    queue_depth: u32,
    /// Most recent client report, held until the next flush so both sides land in one row.
    last_client: ClientMetricsReport,
    /// Start of the current window.
    window_start: Instant,
    /// Open CSV log for this session (None if it couldn't be created — instrumentation
    /// then degrades to HUD-only, never fatal).
    log: Option<File>,
}

pub struct Metrics {
    inner: Mutex<Inner>,
}

/// p-th percentile (0..=100) via nearest-rank on a sorted slice. Small windows (~90
/// samples/s), so an O(n log n) sort per flush is free.
// ponytail: nearest-rank on a per-second sort; upgrade to a streaming quantile
// (P²/t-digest) only if the flush ever shows up in a profile.
fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let rank = ((p / 100.0) * sorted.len() as f64).ceil() as usize;
    let idx = rank.saturating_sub(1).min(sorted.len() - 1);
    sorted[idx]
}

impl Metrics {
    /// Create a session collector and open its CSV log under `<config>/weylus/metrics/`.
    pub fn new() -> Self {
        let log = Self::open_log();
        Self {
            inner: Mutex::new(Inner {
                encode_ms: Vec::with_capacity(128),
                bytes: 0,
                frames: 0,
                queue_depth: 0,
                last_client: ClientMetricsReport::default(),
                window_start: Instant::now(),
                log,
            }),
        }
    }

    fn open_log() -> Option<File> {
        let mut dir = dirs::config_dir()?;
        dir.push("weylus");
        dir.push("metrics");
        if let Err(e) = std::fs::create_dir_all(&dir) {
            warn!("Failed to create metrics dir: {e}");
            return None;
        }
        // One file per session (unix-seconds stamp is enough to keep runs apart / sortable).
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        dir.push(format!("session-{stamp}.csv"));
        match File::create(&dir) {
            Ok(mut f) => {
                let _ = writeln!(
                    f,
                    "host_ts_ms,capture_fps,encode_ms_p50,encode_ms_p99,queue_depth,bytes_per_frame,\
                     client_ts_ms,presented_fps,p99_frame_ms,dropped_ratio,e2e_latency_ms,mse_buffer_s"
                );
                info!("Metrics log: {}", dir.display());
                Some(f)
            }
            Err(e) => {
                warn!("Failed to open metrics log {}: {e}", dir.display());
                None
            }
        }
    }

    /// Hot-path hook: called once per emitted frame from the encode thread.
    /// `encode_ms` is the wall time for this frame's encode; `bytes` the fragment size;
    /// `backlog` the capture-loop's dropped/pending-frame count for this tick.
    // ponytail: queue_depth is sourced from the capture loop's `frames_passed` backlog
    // (the only pending-frame signal visible at this site); the bounded outbound WS
    // channel's true depth isn't exposed here. Upgrade path: thread the channel len in
    // if the backlog proxy proves too coarse.
    pub fn record_encode(&self, encode_ms: f64, bytes: usize, backlog: u32) {
        let mut inner = self.inner.lock().unwrap();
        inner.encode_ms.push(encode_ms);
        inner.bytes += bytes as u64;
        inner.frames += 1;
        inner.queue_depth = backlog;
    }

    /// Fold in a client-reported sample (arrives on the WS receive thread).
    pub fn record_client(&self, report: ClientMetricsReport) {
        self.inner.lock().unwrap().last_client = report;
    }

    /// If a ≥1s window has elapsed, compute the summary, append a CSV row, reset the
    /// window and return the `HostMetricsSummary` to push back to the client. Returns
    /// `None` when the window isn't full yet (cheap, no allocation).
    pub fn maybe_flush(&self) -> Option<HostMetricsSummary> {
        let mut inner = self.inner.lock().unwrap();
        let elapsed = inner.window_start.elapsed().as_secs_f64();
        if elapsed < 1.0 {
            return None;
        }

        inner.encode_ms.sort_by(|a, b| a.total_cmp(b));
        let capture_fps = inner.frames as f64 / elapsed;
        let bytes_per_frame = if inner.frames > 0 {
            inner.bytes as f64 / inner.frames as f64
        } else {
            0.0
        };
        let host = HostMetricsSummary {
            host_ts_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs_f64() * 1000.0)
                .unwrap_or(0.0),
            capture_fps,
            encode_ms_p50: percentile(&inner.encode_ms, 50.0),
            encode_ms_p99: percentile(&inner.encode_ms, 99.0),
            queue_depth: inner.queue_depth,
            bytes_per_frame,
        };
        let client = inner.last_client;

        if let Some(f) = inner.log.as_mut() {
            let _ = writeln!(
                f,
                "{},{:.2},{:.3},{:.3},{},{:.1},{},{:.2},{:.3},{:.5},{:.2},{:.3}",
                host.host_ts_ms,
                host.capture_fps,
                host.encode_ms_p50,
                host.encode_ms_p99,
                host.queue_depth,
                host.bytes_per_frame,
                client.client_ts_ms,
                client.presented_fps,
                client.p99_frame_ms,
                client.dropped_ratio,
                client.e2e_latency_ms,
                client.mse_buffer_s,
            );
        }

        inner.encode_ms.clear();
        inner.bytes = 0;
        inner.frames = 0;
        inner.window_start = Instant::now();
        Some(host)
    }
}

impl Default for Metrics {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentile_nearest_rank() {
        // 1..=100 → p99 is the 99th value (99.0), p50 the 50th (50.0).
        let data: Vec<f64> = (1..=100).map(|x| x as f64).collect();
        assert_eq!(percentile(&data, 99.0), 99.0);
        assert_eq!(percentile(&data, 50.0), 50.0);
        assert_eq!(percentile(&data, 100.0), 100.0);
        assert_eq!(percentile(&[], 99.0), 0.0);
    }

    #[test]
    fn wire_schema_roundtrips() {
        // Proves the transport-agnostic schema (de)serializes and survives a JSON round
        // trip — the contract the client and any future native path must both honor.
        let r = ClientMetricsReport {
            client_ts_ms: 1234.5,
            presented_fps: 90.0,
            p99_frame_ms: 12.3,
            dropped_ratio: 0.004,
            e2e_latency_ms: 8.0,
            mse_buffer_s: 0.2,
        };
        let json = serde_json::to_string(&r).unwrap();
        let back: ClientMetricsReport = serde_json::from_str(&json).unwrap();
        assert_eq!(r, back);
    }
}
