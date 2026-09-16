//! Tauri command handlers for the control panel — wired to the real Weylus core.
//!
//! The core lives in the sibling `weylus` lib (repo-root `src/lib.rs`); this
//! crate depends on it via `path = "../.."`. Shared process state (the running
//! server, the live `Config`) is held in Tauri managed state ([`AppState`]);
//! per-device profiles are stateless and go straight through
//! [`weylus::profile::ProfileStore`].

use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Mutex};

use serde::Serialize;
use tauri::path::BaseDirectory;
use tauri::{AppHandle, Manager, State};
use tauri_plugin_autostart::ManagerExt;

use weylus::config::{self, Config};
use weylus::profile::{Profile, ProfileStore};
use weylus::transport::adb;
use weylus::virtual_display::{self, VirtualDisplayConfig};
use weylus::weylus::Weylus;

/// Android package id of the bundled Weylus tablet shell.
const WEYLUS_PACKAGE: &str = "com.weylus.shell";

/// Resolve the bundled APK path (Resource base dir). `Some` only in a bundled
/// build where the resource actually exists; `None` in dev.
pub fn bundled_apk_path(app: &AppHandle) -> Option<PathBuf> {
    let p = app
        .path()
        .resolve("resources/weylus-shell.apk", BaseDirectory::Resource)
        .ok()?;
    // Non-empty check: the repo ships a 0-byte placeholder so `tauri build`'s
    // resource glob resolves; the real APK is staged by scripts/build_release.ps1.
    // Treat an empty/placeholder file as "no bundled APK" (dev).
    let non_empty = std::fs::metadata(&p).map(|m| m.len() > 0).unwrap_or(false);
    non_empty.then_some(p)
}

/// Server status pushed to the panel header.
#[derive(Clone, Debug, Serialize)]
pub struct ServerStatus {
    pub running: bool,
    /// LAN URL for the tablet browser, once running.
    pub url: Option<String>,
    pub access_code: Option<String>,
}

/// Quality toggles surfaced in the panel (maps to Config.usb_link + Profile.video).
/// Only `usb_link` is consumed today (see `set_quality`); the rest are part of the
/// stable UI payload shape and persisted per-device via the Profile editor.
#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
#[allow(dead_code)]
pub struct QualitySettings {
    /// `usb_link` in `config.rs`: steady high quality, adaptive OFF.
    pub usb_link: bool,
    /// client-side adaptive quality on/off (inverse of usb_link; UI-only today).
    pub adaptive: bool,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

/// One adb device as the UI sees it (mirrors `adb::AdbDevice` + known flag).
#[derive(Clone, Debug, Serialize)]
pub struct DeviceInfo {
    pub serial: String,
    pub label: String,
    pub state: String,
    /// whether a Profile is already saved for this serial (first-contact vs known).
    pub known: bool,
}

/// Process-global panel state: the live server handle + the working `Config`.
///
/// ponytail: one coarse `Mutex` guards the whole thing. `Weylus::start/stop`
/// need `&mut` and the type isn't cheaply `Sync`, so a global lock is simplest;
/// commands are user-driven and rare, so contention is a non-issue. Per-field
/// locks only if the panel ever fires concurrent commands that matter.
pub struct AppState {
    inner: Mutex<Inner>,
    pub web_port_atomic: Arc<AtomicU16>,
}

struct Inner {
    weylus: Weylus,
    config: Config,
    running: bool,
}

impl AppState {
    /// The web port the server binds / the watcher reverse-tunnels.
    #[allow(dead_code)]
    pub fn web_port(&self) -> u16 {
        self.web_port_atomic.load(Ordering::Relaxed)
    }

    pub fn web_port_atomic(&self) -> Arc<AtomicU16> {
        self.web_port_atomic.clone()
    }

    /// Whether to launch hidden to the tray (panel not shown on Ready).
    pub fn start_minimized(&self) -> bool {
        self.inner.lock().unwrap().config.start_minimized
    }

    /// Whether to start the Weylus server automatically on launch.
    pub fn auto_start(&self) -> bool {
        self.inner.lock().unwrap().config.auto_start
    }
}

impl Default for AppState {
    fn default() -> Self {
        // Load the persisted config, falling back to clap defaults (no file yet).
        let config = config::read_config().unwrap_or_else(config::default_config);
        let web_port_atomic = Arc::new(AtomicU16::new(config.web_port));
        Self {
            inner: Mutex::new(Inner {
                weylus: Weylus::new(),
                config,
                running: false,
            }),
            web_port_atomic,
        }
    }
}

/// Managed-state alias (kept for `main.rs`'s `.manage(...)`).
pub type SharedState = AppState;

/// Best-effort LAN URL the tablet browser connects to, mirroring `gui.rs`'s
/// start path: detect a routable local IP when bound to an unspecified address.
fn server_url(config: &Config) -> Option<String> {
    let mut addr = SocketAddr::new(config.bind_address, config.web_port);
    if addr.ip().is_unspecified() {
        if let Some(ip) = detect_local_ip(addr.ip().is_ipv6()) {
            addr.set_ip(ip);
        } else {
            addr.set_ip(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST));
        }
    }
    Some(format!("http://{addr}"))
}

/// A routable local IP via a throwaway UDP socket. Tests public and private gateway
/// targets so offline LANs and hotspots still resolve their local interface IP.
fn detect_local_ip(ipv6: bool) -> Option<IpAddr> {
    let (bind, targets): (&str, &[&str]) = if ipv6 {
        ("[::]:0", &["[2001:4860:4860::8888]:80", "[fe80::1]:80"])
    } else {
        (
            "0.0.0.0:0",
            &[
                "8.8.8.8:80",
                "1.1.1.1:80",
                "192.168.1.1:80",
                "10.0.0.1:80",
                "172.16.0.1:80",
            ],
        )
    };
    let sock = UdpSocket::bind(bind).ok()?;
    for target in targets {
        if sock.connect(target).is_ok() {
            if let Ok(addr) = sock.local_addr() {
                if !addr.ip().is_unspecified() {
                    return Some(addr.ip());
                }
            }
        }
    }
    None
}

fn status_of(inner: &Inner) -> ServerStatus {
    ServerStatus {
        running: inner.running,
        url: inner.running.then(|| server_url(&inner.config)).flatten(),
        access_code: inner.config.access_code.clone(),
    }
}

// ── Server lifecycle ─────────────────────────────────────────────────────────

#[tauri::command]
pub fn get_status(state: State<SharedState>) -> ServerStatus {
    status_of(&state.inner.lock().unwrap())
}

#[tauri::command]
pub fn start_server(state: State<SharedState>) -> Result<ServerStatus, String> {
    let mut inner = state.inner.lock().unwrap();
    if inner.running {
        return Ok(status_of(&inner));
    }
    config::write_config(&inner.config);
    let config = inner.config.clone();
    // ponytail: web messages (only UInputInaccessible on Linux) are dropped —
    // this app is Windows-first and tray-only (no console to print to). Route
    // `msg` to a Tauri event if Linux support ever matters.
    inner
        .weylus
        .start(&config, |_msg| {})
        .map_err(|e| format!("Failed to start server: {e}"))?;
    inner.running = true;
    Ok(status_of(&inner))
}

#[tauri::command]
pub fn stop_server(state: State<SharedState>) -> ServerStatus {
    let mut inner = state.inner.lock().unwrap();
    if inner.running {
        inner.weylus.stop();
        inner.running = false;
    }
    status_of(&inner)
}

// ── Start-in-tray toggle ──────────────────────────────────────────────────────

#[tauri::command]
pub fn get_start_minimized(state: State<SharedState>) -> bool {
    state.inner.lock().unwrap().config.start_minimized
}

#[tauri::command]
pub fn set_start_minimized(value: bool, state: State<SharedState>) {
    let mut inner = state.inner.lock().unwrap();
    inner.config.start_minimized = value;
    config::write_config(&inner.config);
}

// ── Web port ────────────────────────────────────────────────────────────────

#[tauri::command]
pub fn get_web_port(state: State<SharedState>) -> u16 {
    state.inner.lock().unwrap().config.web_port
}

#[tauri::command]
pub fn set_web_port(port: u16, state: State<SharedState>) -> Result<(), String> {
    if port < 1024 {
        return Err("Port must be between 1024 and 65535".into());
    }
    let mut inner = state.inner.lock().unwrap();
    inner.config.web_port = port;
    state.web_port_atomic.store(port, Ordering::Relaxed);
    config::write_config(&inner.config);
    Ok(())
}

// ── Access code ──────────────────────────────────────────────────────────────

#[tauri::command]
pub fn set_access_code(code: Option<String>, state: State<SharedState>) {
    let mut inner = state.inner.lock().unwrap();
    inner.config.access_code = code.filter(|c| !c.is_empty());
    config::write_config(&inner.config);
}

// ── Per-device profiles ──────────────────────────────────────────────────────

#[tauri::command]
pub fn get_profile(serial: String) -> Profile {
    ProfileStore::load(&serial)
}

#[tauri::command]
pub fn set_profile(serial: String, profile: Profile) -> Result<(), String> {
    ProfileStore::save(&serial, &profile).map_err(|e| e.to_string())
}

// ── Quality toggles ──────────────────────────────────────────────────────────

#[tauri::command]
pub fn get_quality(state: State<SharedState>) -> QualitySettings {
    let inner = state.inner.lock().unwrap();
    QualitySettings {
        usb_link: inner.config.usb_link,
        adaptive: !inner.config.usb_link,
        width: 2560,
        height: 1440,
        fps: 90,
    }
}

#[tauri::command]
pub fn set_quality(quality: QualitySettings, state: State<SharedState>) {
    let mut inner = state.inner.lock().unwrap();
    inner.config.usb_link = quality.usb_link;
    config::write_config(&inner.config);
    // ponytail: width/height/fps belong to the *active device's* Profile.video,
    // not global Config, and the panel has no "active device" concept wired to
    // this command yet — so only the usb_link knob is persisted here. The
    // ProfileEditor already saves resolution/fps per device via set_profile.
}

// ── Virtual display ──────────────────────────────────────────────────────────

#[tauri::command]
pub fn set_virtual_display(enabled: bool) -> Result<String, String> {
    use weylus::virtual_display::VirtualDisplayResult::*;
    let result = if enabled {
        let r = virtual_display::enable(&VirtualDisplayConfig::default());
        // Armed until a device connects; the websocket handler releases it on connect.
        virtual_display::lock_out_cursor();
        r
    } else {
        virtual_display::release_cursor();
        virtual_display::disable()
    };
    match result {
        Success(msg) => Ok(msg),
        Error(msg) => Err(msg),
        UnsupportedPlatform => Err("Virtual display is not supported on this platform.".into()),
    }
}

/// Real current state of the virtual monitor, for the settings toggle. Read from the OS, not from
/// anything we remember: a `disable()` persists across app restarts and reboots.
#[tauri::command]
pub fn get_virtual_display() -> bool {
    virtual_display::is_enabled()
}

// ── Device detection ─────────────────────────────────────────────────────────

/// Current adb devices, each tagged with whether a Profile is already saved.
/// Shared with the watcher's `device-changed` snapshot (see `main.rs`).
pub fn device_snapshot() -> Vec<DeviceInfo> {
    adb::list_devices()
        .unwrap_or_default()
        .into_iter()
        .map(|d| DeviceInfo {
            known: ProfileStore::exists(&d.serial),
            label: d.label(),
            serial: d.serial,
            state: d.state,
        })
        .collect()
}

#[tauri::command]
pub fn list_devices() -> Vec<DeviceInfo> {
    device_snapshot()
}

/// Persist the chosen preset for a first-contact device and (if still plugged)
/// re-launch its shell in the new role. Calls the watcher's free-fn resolver.
#[tauri::command]
pub fn resolve_new_device(serial: String, preset: Profile, state: State<SharedState>) {
    let web_port = state.inner.lock().unwrap().config.web_port;
    weylus::transport::watcher::resolve_new_device(&serial, preset, web_port);
}

// ── Bundled APK install / uninstall ────────────────────────────────────────────

#[tauri::command]
pub fn install_apk(serial: String, app: AppHandle) -> Result<String, String> {
    let apk_path = bundled_apk_path(&app)
        .ok_or("Bundled APK not found (dev build?). Install the tablet shell manually via adb.")?;
    let apk = apk_path.to_string_lossy();
    adb::install_apk(&serial, &apk)
        .map(|_| format!("Installed {WEYLUS_PACKAGE} on {serial}"))
        .map_err(|e| format!("adb install failed: {e}"))
}

#[tauri::command]
pub fn uninstall_apk(serial: String) -> Result<String, String> {
    adb::uninstall_apk(&serial, WEYLUS_PACKAGE)
        .map(|_| format!("Uninstalled {WEYLUS_PACKAGE} from {serial}"))
}

// ── Virtual-display driver install / uninstall (Windows, pnputil) ───────────────

/// Run pnputil with the given args, capturing stdout+stderr+exit code (NON-elevated).
/// Only safe for read-only queries like `/enum-drivers`; mutating ops go through [`elevated_ps`].
/// CREATE_NO_WINDOW so no console flashes (mirrors the core's adb pattern).
#[cfg(target_os = "windows")]
fn pnputil(args: &[&str]) -> Result<(bool, String), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let out = std::process::Command::new("pnputil")
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("failed to run pnputil: {e}"))?;
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    Ok((out.status.success(), text))
}

/// Run a PowerShell `script` **elevated** (UAC prompt), returning `(pnputil_succeeded, output)`.
///
/// Driver (un)install via pnputil needs admin. Rather than force the whole tray agent to run
/// elevated — which would nag UAC on every launch and break the Run-key launch-on-login the app
/// offers — we elevate just this one operation via ShellExecute "runas". An elevated child can't
/// inherit our stdout pipe, so the elevated script tees its transcript to a temp file we read
/// back, and we exit with the script's `$LASTEXITCODE` (arrange scripts so pnputil runs last).
#[cfg(target_os = "windows")]
fn elevated_ps(script: &str) -> Result<(bool, String), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let dir = std::env::temp_dir();
    let stamp = std::process::id();
    let ps1 = dir.join(format!("weylus-driver-{stamp}.ps1"));
    let log = dir.join(format!("weylus-driver-{stamp}.log"));
    let _ = std::fs::remove_file(&log);

    // Elevated script: run the caller's commands, tee everything (incl. stderr via *>&1) to $log,
    // exit with the last native command's code.
    let full = format!(
        "$ErrorActionPreference='Continue'\n& {{\n{script}\n}} *>&1 | Tee-Object -FilePath \"{log}\"\nexit $LASTEXITCODE\n",
        log = log.display()
    );
    std::fs::write(&ps1, full).map_err(|e| format!("failed to write elevation script: {e}"))?;

    // Outer (non-elevated) launcher: Start-Process ... -Verb RunAs triggers the UAC prompt; the
    // temp .ps1 avoids two-layer quoting. -WindowStyle Hidden keeps the elevated console invisible.
    let outer = format!(
        "$p = Start-Process powershell -ArgumentList '-NoProfile','-ExecutionPolicy','Bypass','-File','{ps1}' -Verb RunAs -WindowStyle Hidden -Wait -PassThru; exit $p.ExitCode",
        ps1 = ps1.display()
    );
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &outer])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("failed to launch elevated helper: {e}"))?;

    let text = std::fs::read_to_string(&log).unwrap_or_default();
    let _ = std::fs::remove_file(&ps1);
    let _ = std::fs::remove_file(&log);

    let ok = out.status.success();
    if text.trim().is_empty() {
        // Empty transcript almost always means the UAC prompt was declined (Start-Process throws).
        let err = String::from_utf8_lossy(&out.stderr);
        let msg = if err.trim().is_empty() {
            "no output — the Windows elevation (UAC) prompt was likely declined.".to_string()
        } else {
            err.trim().to_string()
        };
        return Ok((ok, msg));
    }
    Ok((ok, text))
}

/// Build the elevated install script: stage the driver's `vdd_settings.xml` (a `pnputil`-only
/// install skips the setup exe that normally creates `C:\VirtualDisplayDriver\`), grant
/// Authenticated Users (SID `S-1-5-11`, locale-independent) Modify so a non-elevated Weylus can
/// edit advertised modes, then add the driver. pnputil runs last so its exit code is returned.
#[cfg(target_os = "windows")]
fn install_script(inf: &std::path::Path, settings: &std::path::Path) -> String {
    let mut s = String::from(
        "$vddDir = 'C:\\VirtualDisplayDriver'\nNew-Item -ItemType Directory -Force -Path $vddDir | Out-Null\n",
    );
    if settings.exists() {
        s.push_str(&format!(
            "if (-not (Test-Path \"$vddDir\\vdd_settings.xml\")) {{ Copy-Item '{}' \"$vddDir\\vdd_settings.xml\" -Force }}\n",
            settings.display()
        ));
    }
    s.push_str("icacls $vddDir /grant '*S-1-5-11:(OI)(CI)M' | Out-Null\n");
    s.push_str(&format!(
        "pnputil /add-driver '{}' /install\n",
        inf.display()
    ));
    s
}

#[tauri::command]
#[cfg(target_os = "windows")]
pub fn install_driver(app: AppHandle) -> Result<String, String> {
    let dir = app
        .path()
        .resolve("resources/driver", BaseDirectory::Resource)
        .map_err(|e| format!("could not resolve bundled driver dir: {e}"))?;
    let inf = std::fs::read_dir(&dir)
        .map_err(|_| "Bundled driver not found (dev build?).".to_string())?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("inf")))
        .ok_or("Bundled driver not found (no .inf in resources/driver).")?;

    let settings = dir.join("vdd_settings.xml");
    let (ok, output) = elevated_ps(&install_script(&inf, &settings))?;
    if ok {
        Ok(format!("Driver installed:\n{output}"))
    } else {
        Err(format!(
            "Driver install failed (or the elevation prompt was declined):\n{output}"
        ))
    }
}

#[tauri::command]
#[cfg(not(target_os = "windows"))]
pub fn install_driver(_app: AppHandle) -> Result<String, String> {
    Err("Driver install is Windows-only.".into())
}

#[tauri::command]
#[cfg(target_os = "windows")]
pub fn uninstall_driver() -> Result<String, String> {
    let (_, list) = pnputil(&["/enum-drivers"])?;
    // ponytail: match the virtual-display-rs driver block by an identity substring, then
    // read its untranslated "oemNN.inf" value (locale-robust — only the block *labels* are
    // localized, not the oem token). TEST SESSION TODO: (1) confirm which of these needles
    // actually appears in real `pnputil /enum-drivers` output; (2) pnputil emits the console
    // OEM codepage, not UTF-8, so `from_utf8_lossy` may mangle non-ASCII on localized Windows —
    // prefer matching an ASCII-only field (provider/original-name) or decode the codepage.
    // Match the MTT VDD driver we ship (MttVDD.inf). The bare substring "MTT" is intentionally
    // NOT a needle — it substring-matches unrelated OEM drivers and could delete the wrong one.
    let oem = find_oem_inf(
        &list,
        &["MttVDD", "VirtualDisplayDriver", "Virtual Display Driver"],
    );
    let Some(oem) = oem else {
        return Ok("Driver not installed.".into());
    };
    // `oem` is an "oemNN.inf" token (no spaces/quotes) — safe to interpolate.
    let (ok, output) = elevated_ps(&format!("pnputil /delete-driver {oem} /uninstall /force\n"))?;
    if ok {
        Ok(format!("Driver uninstalled ({oem}):\n{output}"))
    } else {
        Err(format!(
            "Driver uninstall failed (or the elevation prompt was declined):\n{output}"
        ))
    }
}

/// Parse `pnputil /enum-drivers` output for the `oemNN.inf` whose block contains
/// any of `needles`. Blocks are separated by blank lines; the published name line
/// reads e.g. "Published Name: oem12.inf".
#[cfg(target_os = "windows")]
fn find_oem_inf(list: &str, needles: &[&str]) -> Option<String> {
    for block in list.split("\r\n\r\n").flat_map(|b| b.split("\n\n")) {
        if needles.iter().any(|n| block.contains(n)) {
            for line in block.lines() {
                if let Some((_, name)) = line.split_once(':') {
                    let name = name.trim();
                    if name.to_ascii_lowercase().ends_with(".inf") && name.starts_with("oem") {
                        return Some(name.to_string());
                    }
                }
            }
        }
    }
    None
}

#[tauri::command]
#[cfg(not(target_os = "windows"))]
pub fn uninstall_driver() -> Result<String, String> {
    Err("Driver uninstall is Windows-only.".into())
}

// ── Auto-start (start server on launch) ─────────────────────────────────────────

#[tauri::command]
pub fn get_auto_start(state: State<SharedState>) -> bool {
    state.inner.lock().unwrap().config.auto_start
}

#[tauri::command]
pub fn set_auto_start(value: bool, state: State<SharedState>) {
    let mut inner = state.inner.lock().unwrap();
    inner.config.auto_start = value;
    config::write_config(&inner.config);
}

// ── Launch on login (OS autostart, via plugin) ──────────────────────────────────

#[tauri::command]
pub fn get_launch_on_login(app: AppHandle) -> Result<bool, String> {
    app.autolaunch().is_enabled().map_err(|e| e.to_string())
}

#[tauri::command]
pub fn set_launch_on_login(value: bool, app: AppHandle) -> Result<(), String> {
    let mgr = app.autolaunch();
    if value {
        mgr.enable().map_err(|e| e.to_string())
    } else {
        mgr.disable().map_err(|e| e.to_string())
    }
}

// ── Cursor-barrier status ────────────────────────────────────────────────────────

#[tauri::command]
pub fn get_barrier_status() -> weylus::virtual_display::BarrierStatus {
    weylus::virtual_display::barrier_status()
}

// ── Monitors list ───────────────────────────────────────────────────────────────

#[derive(Clone, Debug, Serialize)]
pub struct MonitorInfo {
    pub id: String,
    pub label: String,
    pub is_virtual: bool,
}

#[tauri::command]
#[cfg(target_os = "windows")]
pub fn list_monitors() -> Vec<MonitorInfo> {
    use weylus::capturable::win_ctx::WinCtx;
    let winctx = WinCtx::new();
    winctx
        .get_outputs()
        .iter()
        .enumerate()
        .map(|(i, o)| {
            let is_virtual = weylus::virtual_display::is_virtual_monitor(&o.DeviceName);
            let raw_name = String::from_utf16_lossy(o.DeviceName.as_ref())
                .trim_matches('\0')
                .trim()
                .to_string();
            let id = raw_name.trim_start_matches(r"\\.\").to_string();
            let r = o.DesktopCoordinates;
            let w = (r.right - r.left).max(0);
            let h = (r.bottom - r.top).max(0);
            let tag = if is_virtual { " [Virtual Display]" } else { "" };
            let label = format!("Display {} ({w}×{h}){tag}", i + 1);
            MonitorInfo {
                id,
                label,
                is_virtual,
            }
        })
        .collect()
}

#[tauri::command]
#[cfg(not(target_os = "windows"))]
pub fn list_monitors() -> Vec<MonitorInfo> {
    vec![]
}
