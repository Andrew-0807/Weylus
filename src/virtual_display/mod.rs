//! Experimental virtual-display (second monitor) support.
//!
//! Weylus can stream *any* attached monitor: [`crate::capturable::get_capturables`]
//! enumerates every display, so a second/virtual monitor shows up automatically both in the
//! tablet's capture dropdown and in the desktop panel.
//!
//! This module provides display detection plus creation/removal of virtual outputs. What is
//! actually implemented today:
//! - **Windows:** enable/disable delegate to [`idd_ipc`], which drives the signed **MTT VDD**
//!   Indirect Display Driver over its Named Pipe (`SETDISPLAYCOUNT`; custom modes, e.g.
//!   2560×1440@90 — no fixed-EDID pixelation ceiling). Detection enumerates outputs via
//!   `capturable::win_ctx`. (BUILD-SPEC D4.)
//! - **Linux (Hyprland only):** `hyprctl output create headless WEYLUS-1` plus
//!   `hyprctl eval hl.monitor(...)` for the mode; detection reads `hyprctl monitors -j`.
//! - **Other OSes:** unsupported.

#[cfg(target_os = "windows")]
pub mod elevate;

#[cfg(target_os = "windows")]
mod idd_ipc;

#[cfg(target_os = "windows")]
mod cursor_barrier;

#[cfg(target_os = "linux")]
use std::process::Command;

/// A single display currently attached to the desktop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayInfo {
    /// Human-readable identifier (OS device name).
    pub name: String,
    /// Pixel dimensions, if known.
    pub width: u32,
    pub height: u32,
}

impl DisplayInfo {
    pub fn describe(&self) -> String {
        if self.width > 0 && self.height > 0 {
            format!("{} — {}×{}", self.name, self.width, self.height)
        } else {
            self.name.clone()
        }
    }
}

/// Snapshot of the displays attached to the desktop right now.
#[derive(Debug, Clone, Default)]
pub struct DisplaySnapshot {
    pub displays: Vec<DisplayInfo>,
    /// Set when enumeration is unavailable on this platform/build.
    pub unsupported: bool,
}

impl DisplaySnapshot {
    /// One-line summary suitable for a status label.
    pub fn summary(&self) -> String {
        if self.unsupported {
            return "Display detection is not available on this platform.".to_string();
        }
        match self.displays.len() {
            0 => "No displays detected.".to_string(),
            1 => "1 display attached. Enable virtual display below or install driver.".to_string(),
            n => format!("{n} displays attached (including virtual monitor)."),
        }
    }
}

/// Configuration for creating or enabling a virtual display.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VirtualDisplayConfig {
    pub width: u32,
    pub height: u32,
    pub refresh_rate: u32,
}

impl Default for VirtualDisplayConfig {
    fn default() -> Self {
        Self {
            width: 1920,
            height: 1080,
            refresh_rate: 165,
        }
    }
}

impl VirtualDisplayConfig {
    /// Parse a `WxH@R` mode string, e.g. `2560x1440@90`. The `x` is case-insensitive and the
    /// `@R` refresh part is optional (defaults to 60). Returns `None` on malformed or
    /// zero-valued input. Used by the `--virtual-display` CLI flag (no-gui path).
    pub fn parse_mode(s: &str) -> Option<Self> {
        let s = s.trim().to_ascii_lowercase();
        let (res, refresh_rate) = match s.split_once('@') {
            Some((r, hz)) => (r.trim().to_string(), hz.trim().parse::<u32>().ok()?),
            None => (s, 60),
        };
        let (w, h) = res.split_once('x')?;
        let width = w.trim().parse::<u32>().ok()?;
        let height = h.trim().parse::<u32>().ok()?;
        if width == 0 || height == 0 || refresh_rate == 0 {
            return None;
        }
        Some(Self {
            width,
            height,
            refresh_rate,
        })
    }
}

/// Result of an enable/disable virtual display request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VirtualDisplayResult {
    Success(String),
    Error(String),
    UnsupportedPlatform,
}

/// Enumerate the displays currently attached to the desktop.
pub fn detect() -> DisplaySnapshot {
    detect_impl()
}

/// Enable or create a virtual monitor output.
pub fn enable(config: &VirtualDisplayConfig) -> VirtualDisplayResult {
    enable_impl(config)
}

/// Disable or remove the active virtual monitor output.
pub fn disable() -> VirtualDisplayResult {
    disable_impl()
}

/// Whether a virtual monitor is attached to the desktop right now. This is the *real* state, not
/// something Weylus remembers: on Windows [`disable`] detaches the display in the registry, so the
/// answer survives an app restart or reboot and the UI toggle must read it rather than assume off.
pub fn is_enabled() -> bool {
    #[cfg(target_os = "windows")]
    {
        idd_ipc::is_enabled()
    }
    #[cfg(target_os = "linux")]
    {
        hypr_virtual_attached()
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        detect_impl().displays.len() > 1
    }
}

/// Set the **active mode** of the attached virtual monitor to `width×height@refresh_rate`
/// (auto-resolution P2, Windows/MTT VDD only). Deduplicated and safe to call on every client
/// Config: a no-op when the mode is unchanged or no virtual display is attached.
#[cfg(target_os = "windows")]
pub fn set_mode(width: u32, height: u32, refresh_rate: u32) -> VirtualDisplayResult {
    let (width, height) = snap_mode(width, height);
    idd_ipc::set_active_mode(width, height, refresh_rate)
}

/// Hyprland: same contract as Windows: a no-op without a virtual output or when unchanged.
#[cfg(target_os = "linux")]
pub fn set_mode(width: u32, height: u32, refresh_rate: u32) -> VirtualDisplayResult {
    let (width, height) = snap_mode(width, height);
    let Some(cur) = hypr_monitors()
        .into_iter()
        .find(|m| m.name == HYPR_VIRTUAL_OUTPUT)
    else {
        return VirtualDisplayResult::Success("No virtual display attached.".into());
    };
    if (cur.px_w, cur.px_h) == (width, height) {
        return VirtualDisplayResult::Success("Mode unchanged.".into());
    }
    let position = format!("{}x{}", cur.x as i64, cur.y as i64);
    match hypr_set_mode(width, height, refresh_rate, &position) {
        Ok(()) => VirtualDisplayResult::Success(format!("{width}x{height}@{refresh_rate}")),
        Err(e) => VirtualDisplayResult::Error(e),
    }
}

/// Round a client-requested mode to something the driver can advertise cleanly: both dimensions
/// to a multiple of 8, clamped to a usable desktop range. Raw browser viewports (e.g. 2700×1907)
/// would otherwise add fractional junk modes to `vdd_settings.xml`, one per device.
/// Aspect is *not* forced to 16:9 — snapping to a mode table would letterbox ultrawide panels.
pub fn snap_mode(width: u32, height: u32) -> (u32, u32) {
    let snap8 = |v: u32| (v / 8) * 8;
    (
        snap8(width).clamp(640, 4096),
        snap8(height).clamp(480, 2160),
    )
}

/// Confine the mouse cursor to the real monitors while no device is streaming, so it can't
/// wander onto (or drag windows onto) the blank virtual display. Flash-free: the monitor stays
/// plugged and only cursor reach is gated. No-op when no virtual display is attached, and on
/// non-Windows platforms.
pub fn lock_out_cursor() {
    #[cfg(target_os = "windows")]
    cursor_barrier::lock_out();
}

/// Release the cursor confinement set by [`lock_out_cursor`] (call when a device connects).
pub fn release_cursor() {
    #[cfg(target_os = "windows")]
    cursor_barrier::release();
}

/// Check whether the display adapter/output belongs to a virtual display.
#[cfg(target_os = "windows")]
pub fn is_virtual_monitor(adapter_name: &[u16; 32]) -> bool {
    cursor_barrier::is_virtual_monitor(adapter_name)
}

#[cfg(not(target_os = "windows"))]
pub fn is_virtual_monitor(_adapter_name: &[u16; 32]) -> bool {
    false
}

/// Serializable snapshot of the cursor-barrier state, for the panel to show whether the
/// barrier armed and why it did/didn't.
///
/// - `armed`: `lock_out` was requested and a virtual monitor was found (bounds set).
/// - `active`: the low-level mouse hook is actually installed and confining.
/// - `last_error`: human-readable reason arming failed (no virtual monitor / hook failure).
#[cfg(target_os = "windows")]
pub use cursor_barrier::BarrierStatus;

#[cfg(not(target_os = "windows"))]
#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct BarrierStatus {
    pub armed: bool,
    pub active: bool,
    pub last_error: Option<String>,
}

/// Read the current cursor-barrier state. On non-Windows, always the default (all off).
pub fn barrier_status() -> BarrierStatus {
    #[cfg(target_os = "windows")]
    {
        cursor_barrier::status()
    }
    #[cfg(not(target_os = "windows"))]
    {
        BarrierStatus::default()
    }
}

/// A URL-safe `?capturable=` hint (e.g. `"DISPLAY3"`) pointing at the attached MTT
/// virtual monitor, or `None` if none is attached. Used by the zero-touch connect
/// to auto-select the virtual display for `source: virtual` profiles — the client's
/// `?capturable=<substring>` resolver matches this against `Desktop \\.\DISPLAYn`.
/// The `\\.\` prefix is stripped because browsers mangle backslashes in URLs.
#[cfg(target_os = "windows")]
pub fn virtual_capturable_hint() -> Option<String> {
    use crate::capturable::win_ctx::WinCtx;
    WinCtx::new().get_outputs().iter().find_map(|o| {
        if cursor_barrier::is_virtual_monitor(&o.DeviceName) {
            let name = String::from_utf16_lossy(&o.DeviceName);
            let name = name.trim_end_matches('\u{0}').trim();
            Some(name.trim_start_matches(r"\\.\").to_string())
        } else {
            None
        }
    })
}

/// Poll for the virtual monitor hint with a brief timeout so newly plugged VDD displays
/// are discovered before handing the URL to the tablet.
#[cfg(target_os = "windows")]
pub fn wait_for_virtual_capturable_hint(timeout: std::time::Duration) -> Option<String> {
    let start = std::time::Instant::now();
    loop {
        if let Some(hint) = virtual_capturable_hint() {
            return Some(hint);
        }
        if start.elapsed() >= timeout {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    None
}

#[cfg(target_os = "linux")]
pub fn virtual_capturable_hint() -> Option<String> {
    hypr_virtual_attached().then(|| HYPR_VIRTUAL_OUTPUT.to_string())
}

#[cfg(target_os = "linux")]
pub fn wait_for_virtual_capturable_hint(timeout: std::time::Duration) -> Option<String> {
    let start = std::time::Instant::now();
    loop {
        if let Some(hint) = virtual_capturable_hint() {
            return Some(hint);
        }
        if start.elapsed() >= timeout {
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
pub fn virtual_capturable_hint() -> Option<String> {
    None
}

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
pub fn wait_for_virtual_capturable_hint(_timeout: std::time::Duration) -> Option<String> {
    None
}

#[cfg(target_os = "windows")]
fn detect_impl() -> DisplaySnapshot {
    use crate::capturable::win_ctx::WinCtx;
    let ctx = WinCtx::new();
    let displays = ctx
        .get_outputs()
        .iter()
        .map(|o| {
            let name = String::from_utf16_lossy(&o.DeviceName);
            let name = name.trim_end_matches('\u{0}').trim().to_string();
            let r = o.DesktopCoordinates;
            DisplayInfo {
                name,
                width: (r.right - r.left).max(0) as u32,
                height: (r.bottom - r.top).max(0) as u32,
            }
        })
        .collect();
    DisplaySnapshot {
        displays,
        unsupported: false,
    }
}

#[cfg(target_os = "windows")]
fn enable_impl(config: &VirtualDisplayConfig) -> VirtualDisplayResult {
    // BUILD-SPEC D4: drive the signed MTT VDD Indirect Display Driver over its Named Pipe
    // (`SETDISPLAYCOUNT`), advertising the caller's custom mode. Parsec VDD is superseded.
    idd_ipc::enable(config)
}

#[cfg(target_os = "windows")]
fn disable_impl() -> VirtualDisplayResult {
    idd_ipc::disable()
}

/// Name of the headless output Weylus creates on Hyprland. Stable, so the portal restore token
/// for it keeps working across sessions.
#[cfg(target_os = "linux")]
pub const HYPR_VIRTUAL_OUTPUT: &str = "WEYLUS-1";

/// One Hyprland output, in layout (logical) coordinates.
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, PartialEq)]
pub struct HyprMonitor {
    pub name: String,
    pub x: f64,
    pub y: f64,
    /// Logical size (pixels / scale, rotated if the transform is 90/270°).
    pub w: f64,
    pub h: f64,
    pub px_w: u32,
    pub px_h: u32,
}

#[cfg(target_os = "linux")]
fn hyprctl(args: &[&str]) -> Result<String, String> {
    let out = Command::new("hyprctl")
        .args(args)
        .output()
        .map_err(|e| format!("hyprctl: {e} (is Hyprland running?)"))?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !out.status.success() || text == "unknown request" || text.starts_with("error") {
        return Err(format!("hyprctl {}: {text}", args.join(" ")));
    }
    Ok(text)
}

#[cfg(target_os = "linux")]
pub fn hypr_monitors() -> Vec<HyprMonitor> {
    let Ok(json) = hyprctl(&["monitors", "-j"]) else {
        return vec![];
    };
    parse_hypr_monitors(&json)
}

#[cfg(target_os = "linux")]
fn parse_hypr_monitors(json: &str) -> Vec<HyprMonitor> {
    let Ok(serde_json::Value::Array(list)) = serde_json::from_str(json) else {
        return vec![];
    };
    list.iter()
        .filter_map(|m| {
            let f = |k: &str| m.get(k).and_then(|v| v.as_f64());
            let (px_w, px_h, scale) = (f("width")?, f("height")?, f("scale").unwrap_or(1.0));
            let rotated = m.get("transform").and_then(|v| v.as_i64()).unwrap_or(0) % 2 == 1;
            let (lw, lh) = (px_w / scale, px_h / scale);
            let (w, h) = if rotated { (lh, lw) } else { (lw, lh) };
            Some(HyprMonitor {
                name: m.get("name")?.as_str()?.to_string(),
                x: f("x")?,
                y: f("y")?,
                w,
                h,
                px_w: px_w as u32,
                px_h: px_h as u32,
            })
        })
        .collect()
}

/// `mon`'s rectangle relative to the bounding box of all outputs. Hyprland maps absolute
/// pointer/tablet devices onto that box, so this is what the uinput devices must scale into.
#[cfg(target_os = "linux")]
pub fn relative_to_layout(mon: &HyprMonitor, all: &[HyprMonitor]) -> (f64, f64, f64, f64) {
    let x0 = all.iter().map(|m| m.x).fold(f64::INFINITY, f64::min);
    let y0 = all.iter().map(|m| m.y).fold(f64::INFINITY, f64::min);
    let x1 = all
        .iter()
        .map(|m| m.x + m.w)
        .fold(f64::NEG_INFINITY, f64::max);
    let y1 = all
        .iter()
        .map(|m| m.y + m.h)
        .fold(f64::NEG_INFINITY, f64::max);
    let (bw, bh) = (x1 - x0, y1 - y0);
    if !(bw > 0.0 && bh > 0.0) {
        return (0.0, 0.0, 1.0, 1.0);
    }
    ((mon.x - x0) / bw, (mon.y - y0) / bh, mon.w / bw, mon.h / bh)
}

#[cfg(target_os = "linux")]
fn detect_impl() -> DisplaySnapshot {
    DisplaySnapshot {
        displays: hypr_monitors()
            .into_iter()
            .map(|m| DisplayInfo {
                name: m.name,
                width: m.px_w,
                height: m.px_h,
            })
            .collect(),
        unsupported: false,
    }
}

#[cfg(target_os = "linux")]
fn hypr_virtual_attached() -> bool {
    hypr_monitors()
        .iter()
        .any(|m| m.name == HYPR_VIRTUAL_OUTPUT)
}

/// Where the user last had the virtual output (ADR 0006 on Hyprland): saved when it is removed,
/// reused when it is created again, so the tablet stays on the side of the desk it sits on.
#[cfg(target_os = "linux")]
fn hypr_position_file() -> Option<std::path::PathBuf> {
    dirs::config_dir().map(|d| d.join("weylus").join("hypr_virtual_position"))
}

/// The output's current layout position as Hyprland's `XxY`, if it is attached.
#[cfg(target_os = "linux")]
fn hypr_current_position() -> Option<String> {
    hypr_monitors()
        .into_iter()
        .find(|m| m.name == HYPR_VIRTUAL_OUTPUT)
        .map(|m| format!("{}x{}", m.x as i64, m.y as i64))
}

#[cfg(target_os = "linux")]
fn hypr_saved_position() -> Option<String> {
    let s = std::fs::read_to_string(hypr_position_file()?).ok()?;
    let s = s.trim();
    // Only `<int>x<int>` goes into the Lua string below.
    let (x, y) = s.split_once('x')?;
    (x.parse::<i64>().is_ok() && y.parse::<i64>().is_ok()).then(|| s.to_string())
}

#[cfg(target_os = "linux")]
fn hypr_set_mode(width: u32, height: u32, refresh_rate: u32, position: &str) -> Result<(), String> {
    // Hyprland 0.57+ is configured in Lua; `hyprctl keyword monitor` no longer exists.
    hyprctl(&[
        "eval",
        &format!(
            "hl.monitor({{ output = \"{HYPR_VIRTUAL_OUTPUT}\", mode = \"{width}x{height}@{refresh_rate}\", position = \"{position}\", scale = 1 }})"
        ),
    ])
    .map(|_| ())
}

#[cfg(target_os = "linux")]
fn enable_impl(config: &VirtualDisplayConfig) -> VirtualDisplayResult {
    let (w, h) = snap_mode(config.width, config.height);
    // Already attached: keep wherever it is now. New: where it was last, else right of the desk.
    let position = match hypr_current_position() {
        Some(p) => p,
        None => {
            if let Err(e) = hyprctl(&["output", "create", "headless", HYPR_VIRTUAL_OUTPUT]) {
                return VirtualDisplayResult::Error(e);
            }
            hypr_saved_position().unwrap_or_else(|| "auto-right".into())
        }
    };
    match hypr_set_mode(w, h, config.refresh_rate, &position) {
        Ok(()) => VirtualDisplayResult::Success(format!(
            "Virtual display {HYPR_VIRTUAL_OUTPUT} at {w}x{h}@{} ({position})",
            config.refresh_rate
        )),
        Err(e) => VirtualDisplayResult::Error(e),
    }
}

#[cfg(target_os = "linux")]
fn disable_impl() -> VirtualDisplayResult {
    let Some(position) = hypr_current_position() else {
        return VirtualDisplayResult::Success("No virtual display attached.".into());
    };
    if let Some(p) = hypr_position_file() {
        let _ = std::fs::create_dir_all(p.parent().unwrap());
        let _ = std::fs::write(p, &position);
    }
    match hyprctl(&["output", "remove", HYPR_VIRTUAL_OUTPUT]) {
        Ok(_) => VirtualDisplayResult::Success(format!("Removed {HYPR_VIRTUAL_OUTPUT}")),
        Err(e) => VirtualDisplayResult::Error(e),
    }
}

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
fn detect_impl() -> DisplaySnapshot {
    DisplaySnapshot {
        displays: vec![],
        unsupported: true,
    }
}

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
fn enable_impl(_config: &VirtualDisplayConfig) -> VirtualDisplayResult {
    VirtualDisplayResult::UnsupportedPlatform
}

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
fn disable_impl() -> VirtualDisplayResult {
    VirtualDisplayResult::UnsupportedPlatform
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_has_sensible_defaults() {
        let cfg = VirtualDisplayConfig::default();
        assert_eq!(cfg.width, 1920);
        assert_eq!(cfg.height, 1080);
        assert_eq!(cfg.refresh_rate, 165);
    }

    #[test]
    fn snap_mode_cleans_raw_viewports() {
        // Clean modes pass through untouched.
        assert_eq!(snap_mode(3200, 1440), (3200, 1440));
        assert_eq!(snap_mode(1280, 720), (1280, 720));
        // The raw-viewport case that polluted vdd_settings.xml.
        assert_eq!(snap_mode(2700, 1907), (2696, 1904));
        // Degenerate / absurd requests are clamped instead of handed to the driver.
        assert_eq!(snap_mode(1, 1), (640, 480));
        assert_eq!(snap_mode(99999, 99999), (4096, 2160));
    }

    #[test]
    fn parse_mode_reads_wxh_at_r() {
        let cfg = VirtualDisplayConfig::parse_mode("2560x1440@90").unwrap();
        assert_eq!(
            cfg,
            VirtualDisplayConfig {
                width: 2560,
                height: 1440,
                refresh_rate: 90
            }
        );
        let cfg_144 = VirtualDisplayConfig::parse_mode("2560x1440@144").unwrap();
        assert_eq!(cfg_144.refresh_rate, 144);
        let cfg_4k_144 = VirtualDisplayConfig::parse_mode("3840x2160@144").unwrap();
        assert_eq!(cfg_4k_144.width, 3840);
        assert_eq!(cfg_4k_144.height, 2160);
        assert_eq!(cfg_4k_144.refresh_rate, 144);

        // Case-insensitive separator and a default refresh when `@R` is omitted.
        let cfg = VirtualDisplayConfig::parse_mode("1920X1080").unwrap();
        assert_eq!(cfg.width, 1920);
        assert_eq!(cfg.height, 1080);
        assert_eq!(cfg.refresh_rate, 60);
        // Malformed / zero inputs are rejected.
        assert!(VirtualDisplayConfig::parse_mode("nonsense").is_none());
        assert!(VirtualDisplayConfig::parse_mode("0x1080@60").is_none());
        assert!(VirtualDisplayConfig::parse_mode("1920x1080@0").is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn hyprland_layout_geometry() {
        // Real `hyprctl monitors -j` shape (trimmed): DP-1 plus the headless output to its right,
        // and a 2x-scaled rotated panel below to check logical sizing.
        let json = r#"[
            {"name":"DP-1","x":0,"y":0,"width":2560,"height":1440,"scale":1.0,"transform":0},
            {"name":"WEYLUS-1","x":2560,"y":0,"width":1280,"height":720,"scale":1.0,"transform":0},
            {"name":"eDP-1","x":0,"y":1440,"width":2880,"height":1800,"scale":2.0,"transform":1}
        ]"#;
        let m = parse_hypr_monitors(json);
        assert_eq!(m.len(), 3);
        assert_eq!((m[2].w, m[2].h), (900.0, 1440.0));
        // Layout box: 3840 x 2880.
        assert_eq!(
            relative_to_layout(&m[0], &m),
            (0.0, 0.0, 2560.0 / 3840.0, 0.5)
        );
        assert_eq!(
            relative_to_layout(&m[1], &m),
            (2560.0 / 3840.0, 0.0, 1280.0 / 3840.0, 0.25)
        );
        assert_eq!(relative_to_layout(&m[0], &m[..1]), (0.0, 0.0, 1.0, 1.0));
    }
}
