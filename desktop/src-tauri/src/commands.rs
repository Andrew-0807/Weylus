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
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_autostart::ManagerExt;

use weylus::config::{self, Config};
use weylus::profile::{Profile, ProfileStore};
use weylus::transport::adb;
use weylus::virtual_display::{self, VirtualDisplayConfig};
use weylus::web::Web2UiMessage;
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

/// Quality toggles surfaced in the panel. Resolution and fps live in the per-device Profile.
#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
pub struct QualitySettings {
    /// `usb_link` in `config.rs`: steady high quality, adaptive OFF.
    pub usb_link: bool,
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
    /// The access code the watcher hands to tablets it opens.
    pub access_code: Arc<Mutex<Option<String>>>,
}

struct Inner {
    weylus: Weylus,
    config: Config,
    running: bool,
    /// Why the saved settings could not be loaded, until the user was told.
    config_error: Option<String>,
    /// Emits server events to the panel. Set once during app setup.
    app: Option<AppHandle>,
}

impl AppState {
    pub fn set_app(&self, app: AppHandle) {
        self.inner.lock().unwrap().app = Some(app);
    }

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
        let (config, config_error) = match config::read_config() {
            Ok(config) => (config, None),
            Err(err) => (None, Some(err)),
        };
        let config = config.unwrap_or_else(config::default_config);
        let access_code = Arc::new(Mutex::new(config.access_code.clone()));
        let web_port_atomic = Arc::new(AtomicU16::new(config.web_port));
        Self {
            inner: Mutex::new(Inner {
                weylus: Weylus::new(),
                config,
                running: false,
                config_error,
                app: None,
            }),
            web_port_atomic,
            access_code,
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

#[tauri::command(async)]
pub fn get_status(state: State<SharedState>) -> ServerStatus {
    status_of(&state.inner.lock().unwrap())
}

#[tauri::command(async)]
pub fn start_server(state: State<SharedState>) -> Result<ServerStatus, String> {
    let mut inner = state.inner.lock().unwrap();
    if inner.running {
        return Ok(status_of(&inner));
    }
    // Reported once instead of starting: the defaults have no access code. Starting again is the
    // user's decision to go on without the damaged settings.
    if let Some(err) = inner.config_error.take() {
        return Err(format!(
            "{err}. Your access code and other settings were reset. Check them, then start again."
        ));
    }
    config::write_config(&inner.config);
    start_locked(&mut inner)?;
    Ok(status_of(&inner))
}

fn start_locked(inner: &mut Inner) -> Result<(), String> {
    let config = inner.config.clone();
    let app = inner.app.clone();
    // ponytail: UInputInaccessible (Linux only) is dropped — this app is Windows-first and
    // tray-only (no console to print to). Route it to a Tauri event if Linux support ever matters.
    inner
        .weylus
        .start(&config, move |msg| {
            if let (Web2UiMessage::ProfileSaved(serial), Some(app)) = (msg, &app) {
                let _ = app.emit("profile-changed", serial);
            }
        })
        .map_err(|e| format!("Failed to start server: {e}"))?;
    inner.running = true;
    Ok(())
}

/// Changes a setting the server reads only at start: restarts a running server with it, and moves
/// connected tablets over. If the server cannot start with it, the old setting is restored.
fn change_server_config(app: &AppHandle, change: impl FnOnce(&mut Config)) -> Result<(), String> {
    let state = app.state::<SharedState>();
    let result = {
        let mut inner = state.inner.lock().unwrap();
        let old = inner.config.clone();
        change(&mut inner.config);
        let mut result = Ok(());
        if inner.running {
            inner.weylus.stop();
            inner.running = false;
            result = start_locked(&mut inner);
            if result.is_err() {
                inner.config = old;
                if let Err(e) = start_locked(&mut inner) {
                    result = Err(e);
                }
            }
        }
        config::write_config(&inner.config);
        state
            .web_port_atomic
            .store(inner.config.web_port, Ordering::Relaxed);
        *state.access_code.lock().unwrap() = inner.config.access_code.clone();
        let _ = app.emit("server-status-changed", inner.running);
        result
    };
    if let Some(watcher) = app.try_state::<weylus::transport::watcher::DeviceWatcher>() {
        watcher.refresh_connected();
    }
    result
}

#[tauri::command(async)]
pub fn stop_server(state: State<SharedState>) -> ServerStatus {
    let mut inner = state.inner.lock().unwrap();
    if inner.running {
        inner.weylus.stop();
        inner.running = false;
    }
    status_of(&inner)
}

// ── Start-in-tray toggle ──────────────────────────────────────────────────────

#[tauri::command(async)]
pub fn get_start_minimized(state: State<SharedState>) -> bool {
    state.inner.lock().unwrap().config.start_minimized
}

#[tauri::command(async)]
pub fn set_start_minimized(value: bool, state: State<SharedState>) {
    let mut inner = state.inner.lock().unwrap();
    inner.config.start_minimized = value;
    config::write_config(&inner.config);
}

// ── Web port ────────────────────────────────────────────────────────────────

#[tauri::command(async)]
pub fn get_web_port(state: State<SharedState>) -> u16 {
    state.inner.lock().unwrap().config.web_port
}

#[tauri::command]
pub async fn set_web_port(port: u16, app: AppHandle) -> Result<(), String> {
    if port < 1024 {
        return Err("Port must be between 1024 and 65535".into());
    }
    blocking(move || change_server_config(&app, |c| c.web_port = port)).await
}

// ── Access code ──────────────────────────────────────────────────────────────

#[tauri::command]
pub async fn set_access_code(code: Option<String>, app: AppHandle) -> Result<(), String> {
    let code = code.filter(|c| !c.is_empty());
    blocking(move || change_server_config(&app, |c| c.access_code = code)).await
}

// ── Per-device profiles ──────────────────────────────────────────────────────

#[tauri::command(async)]
pub fn get_profile(serial: String) -> Profile {
    ProfileStore::load(&serial)
}

#[tauri::command(async)]
pub fn set_profile(serial: String, profile: Profile) -> Result<(), String> {
    ProfileStore::save(&serial, &profile).map_err(|e| e.to_string())
}

/// The tablet's physical panel size, landscape order, for the profile's Native preset.
#[tauri::command]
pub async fn get_panel_size(serial: String) -> Result<(u32, u32), String> {
    tauri::async_runtime::spawn_blocking(move || weylus::transport::adb::panel_size(&serial))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

// ── Quality toggles ──────────────────────────────────────────────────────────

#[tauri::command(async)]
pub fn get_quality(state: State<SharedState>) -> QualitySettings {
    let inner = state.inner.lock().unwrap();
    QualitySettings {
        usb_link: inner.config.usb_link,
    }
}

#[tauri::command]
pub async fn set_quality(quality: QualitySettings, app: AppHandle) -> Result<(), String> {
    blocking(move || change_server_config(&app, |c| c.usb_link = quality.usb_link)).await
}

// ── Virtual display ──────────────────────────────────────────────────────────

/// Runs a blocking closure off the command thread and turns a panicked or cancelled task into an
/// error string.
async fn blocking<T, F>(f: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, String> + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| format!("background task failed: {e}"))?
}

#[tauri::command]
pub async fn set_virtual_display(enabled: bool) -> Result<String, String> {
    blocking(move || set_virtual_display_blocking(enabled)).await
}

fn set_virtual_display_blocking(enabled: bool) -> Result<String, String> {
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
pub async fn get_virtual_display() -> Result<bool, String> {
    blocking(|| Ok(virtual_display::is_enabled())).await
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
pub async fn list_devices() -> Result<Vec<DeviceInfo>, String> {
    blocking(|| Ok(device_snapshot())).await
}

/// Saves the chosen preset for a first-contact device, starts the server if needed, and opens
/// the shell on it in that role. Auto-connect starts off: you turn it on per device.
#[tauri::command]
pub async fn resolve_new_device(
    serial: String,
    preset: Profile,
    app: AppHandle,
) -> Result<(), String> {
    let preset = Profile {
        auto_connect: false,
        ..preset
    };
    blocking(move || {
        start_server(app.state::<SharedState>())?;
        app.state::<weylus::transport::watcher::DeviceWatcher>()
            .resolve_new_device(&serial, &preset)
            .map_err(|e| format!("Could not open the app on {serial}: {e}"))
    })
    .await
}

/// Turns opening the shell on plug-in on or off for one device.
#[tauri::command]
pub async fn set_auto_connect(serial: String, on: bool, app: AppHandle) -> Result<(), String> {
    blocking(move || {
        app.state::<weylus::transport::watcher::DeviceWatcher>()
            .set_auto_connect(&serial, on)
            .map_err(|e| format!("Could not save auto-connect for {serial}: {e}"))
    })
    .await
}

/// Applies `profile` to the stream running on `serial`. Returns `false` when none is running.
#[tauri::command]
pub async fn apply_profile(
    serial: String,
    profile: Profile,
    app: AppHandle,
) -> Result<bool, String> {
    if !profile.video.is_valid() {
        return Err("Resolution or frame rate is out of range.".into());
    }
    blocking(move || {
        app.state::<weylus::transport::watcher::DeviceWatcher>()
            .apply_profile(&serial, &profile)
            .map_err(|e| format!("Could not update the stream on {serial}: {e}"))
    })
    .await
}

/// Starts the server if needed, then opens the tablet shell on `serial`.
#[tauri::command]
pub async fn open_device_app(serial: String, app: AppHandle) -> Result<ServerStatus, String> {
    blocking(move || {
        let status = start_server(app.state::<SharedState>())?;
        app.state::<weylus::transport::watcher::DeviceWatcher>()
            .open_app(&serial)
            .map_err(|e| format!("Could not open the app on {serial}: {e}"))?;
        Ok(status)
    })
    .await
}

// ── Bundled APK install / uninstall ────────────────────────────────────────────

#[tauri::command]
pub async fn install_apk(serial: String, app: AppHandle) -> Result<String, String> {
    let apk_path = bundled_apk_path(&app)
        .ok_or("Bundled APK not found (dev build?). Install the tablet shell manually via adb.")?;
    blocking(move || {
        adb::install_apk(&serial, &apk_path.to_string_lossy())
            .map(|_| format!("Installed {WEYLUS_PACKAGE} on {serial}"))
            .map_err(|e| format!("adb install failed: {e}"))
    })
    .await
}

#[tauri::command]
pub async fn uninstall_apk(serial: String) -> Result<String, String> {
    blocking(move || {
        adb::uninstall_apk(&serial, WEYLUS_PACKAGE)
            .map(|_| format!("Uninstalled {WEYLUS_PACKAGE} from {serial}"))
    })
    .await
}

// ── Virtual-display driver install / uninstall (Windows, pnputil) ───────────────

/// Run pnputil with the given args, capturing stdout+stderr+exit code (NON-elevated).
/// Only safe for read-only queries like `/enum-drivers`; mutating ops go through `driver_setup::elevated_ps`.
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

/// Serializes driver operations, so two commands cannot both see "no device" and create one each.
#[cfg(target_os = "windows")]
static DRIVER_OP: Mutex<()> = Mutex::new(());

/// Decision logic and PowerShell generation for the MTT VDD install. `pnputil /add-driver` only
/// stages a package and binds existing devices. A root-enumerated driver has no device until
/// something creates one, so the install also creates or re-enables the `Root\MttVDD` node.
#[cfg(target_os = "windows")]
mod driver_setup {
    use std::os::windows::process::CommandExt;
    use std::path::Path;
    use std::time::{Duration, Instant};
    use weylus::virtual_display::elevate::{self, ps_quote};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const HARDWARE_ID: &str = r"Root\MttVDD";
    const INF_NAME: &str = "mttvdd.inf";
    const PIPE_PATH: &str = r"\\.\pipe\MTTVirtualDisplayPipe";
    /// Success, ERROR_ALREADY_EXISTS, ERROR_NO_MORE_ITEMS (package already staged or up to date).
    const DONE_CODES: [i32; 3] = [0, 183, 259];
    /// ERROR_SUCCESS_REBOOT_INITIATED, ERROR_SUCCESS_REBOOT_REQUIRED.
    const REBOOT_CODES: [i32; 2] = [1641, 3010];
    const ERROR_PIPE_BUSY: i32 = 231;
    const DN_STARTED: u32 = 0x8;
    const PIPE_TIMEOUT: Duration = Duration::from_secs(15);
    const PIPE_TIMEOUT_REBOOT: Duration = Duration::from_secs(3);

    /// SetupAPI calls for the device node. PowerShell 5.1 compiles this with C# 5.
    const SETUP_HELPER: &str = r#"Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Text;
public static class WeylusMttDevice {
  [StructLayout(LayoutKind.Sequential)] struct DevInfo { public uint cbSize; public Guid ClassGuid; public uint DevInst; public IntPtr Reserved; }
  const uint DIF_REMOVE = 0x05, DIF_REGISTERDEVICE = 0x19, SPDRP_HARDWAREID = 1, DICD_GENERATE_ID = 1, INSTALLFLAG_FORCE = 1;
  static readonly IntPtr Invalid = new IntPtr(-1);
  static Guid DisplayClass = new Guid("4d36e968-e325-11ce-bfc1-08002be10318");
  [DllImport("setupapi.dll", CharSet = CharSet.Unicode, SetLastError = true)] static extern IntPtr SetupDiGetClassDevsW(ref Guid g, string e, IntPtr h, uint f);
  [DllImport("setupapi.dll", SetLastError = true)] static extern IntPtr SetupDiCreateDeviceInfoList(ref Guid g, IntPtr h);
  [DllImport("setupapi.dll", CharSet = CharSet.Unicode, SetLastError = true)] static extern bool SetupDiCreateDeviceInfoW(IntPtr s, string name, ref Guid g, string desc, IntPtr h, uint f, ref DevInfo d);
  [DllImport("setupapi.dll", SetLastError = true)] static extern bool SetupDiEnumDeviceInfo(IntPtr s, uint i, ref DevInfo d);
  [DllImport("setupapi.dll", CharSet = CharSet.Unicode, SetLastError = true)] static extern bool SetupDiGetDeviceRegistryPropertyW(IntPtr s, ref DevInfo d, uint p, IntPtr t, byte[] b, uint n, out uint q);
  [DllImport("setupapi.dll", CharSet = CharSet.Unicode, SetLastError = true)] static extern bool SetupDiSetDeviceRegistryPropertyW(IntPtr s, ref DevInfo d, uint p, byte[] b, uint n);
  [DllImport("setupapi.dll", CharSet = CharSet.Unicode, SetLastError = true)] static extern bool SetupDiGetDeviceInstanceIdW(IntPtr s, ref DevInfo d, StringBuilder b, int n, out int q);
  [DllImport("setupapi.dll", SetLastError = true)] static extern bool SetupDiCallClassInstaller(uint f, IntPtr s, ref DevInfo d);
  [DllImport("setupapi.dll")] static extern bool SetupDiDestroyDeviceInfoList(IntPtr s);
  [DllImport("cfgmgr32.dll")] static extern uint CM_Get_DevNode_Status(out uint st, out uint pr, uint inst, uint f);
  [DllImport("newdev.dll", CharSet = CharSet.Unicode, SetLastError = true)] static extern bool UpdateDriverForPlugAndPlayDevicesW(IntPtr h, string id, string inf, uint f, out bool reboot);
  static DevInfo NewInfo() { DevInfo d = new DevInfo(); d.cbSize = (uint)Marshal.SizeOf(typeof(DevInfo)); return d; }
  static void Check(bool ok, string what) { if (!ok) { int e = Marshal.GetLastWin32Error(); throw new Win32Exception(e, what + " failed: " + new Win32Exception(e).Message); } }
  static bool Matches(IntPtr s, ref DevInfo d, string id) {
    byte[] b = new byte[2048]; uint q;
    if (!SetupDiGetDeviceRegistryPropertyW(s, ref d, SPDRP_HARDWAREID, IntPtr.Zero, b, (uint)b.Length, out q)) return false;
    foreach (string x in Encoding.Unicode.GetString(b, 0, (int)q).Split('\0')) if (string.Equals(x, id, StringComparison.OrdinalIgnoreCase)) return true;
    return false;
  }
  static IntPtr OpenClass() { IntPtr s = SetupDiGetClassDevsW(ref DisplayClass, null, IntPtr.Zero, 0); Check(s != Invalid, "SetupDiGetClassDevs"); return s; }
  public static string[] List(string id) {
    List<string> r = new List<string>(); IntPtr s = OpenClass();
    try {
      DevInfo d = NewInfo();
      for (uint i = 0; SetupDiEnumDeviceInfo(s, i, ref d); i++) {
        if (!Matches(s, ref d, id)) continue;
        StringBuilder sb = new StringBuilder(512); int n;
        Check(SetupDiGetDeviceInstanceIdW(s, ref d, sb, sb.Capacity, out n), "SetupDiGetDeviceInstanceId");
        uint st, pr; uint cr = CM_Get_DevNode_Status(out st, out pr, d.DevInst, 0);
        r.Add("NODE|" + sb + "|" + cr + "|" + st + "|" + pr);
      }
    } finally { SetupDiDestroyDeviceInfoList(s); }
    return r.ToArray();
  }
  public static bool Create(string id, string inf) {
    IntPtr s = SetupDiCreateDeviceInfoList(ref DisplayClass, IntPtr.Zero); Check(s != Invalid, "SetupDiCreateDeviceInfoList");
    try {
      DevInfo d = NewInfo();
      Check(SetupDiCreateDeviceInfoW(s, "Display", ref DisplayClass, null, IntPtr.Zero, DICD_GENERATE_ID, ref d), "SetupDiCreateDeviceInfo");
      byte[] ids = Encoding.Unicode.GetBytes(id + "\0\0");
      Check(SetupDiSetDeviceRegistryPropertyW(s, ref d, SPDRP_HARDWAREID, ids, (uint)ids.Length), "SetupDiSetDeviceRegistryProperty");
      Check(SetupDiCallClassInstaller(DIF_REGISTERDEVICE, s, ref d), "DIF_REGISTERDEVICE");
      bool reboot;
      if (!UpdateDriverForPlugAndPlayDevicesW(IntPtr.Zero, id, inf, INSTALLFLAG_FORCE, out reboot)) {
        int e = Marshal.GetLastWin32Error();
        SetupDiCallClassInstaller(DIF_REMOVE, s, ref d);
        throw new Win32Exception(e, "UpdateDriverForPlugAndPlayDevices failed: " + new Win32Exception(e).Message);
      }
      return reboot;
    } finally { SetupDiDestroyDeviceInfoList(s); }
  }
  public static int Remove(string id) {
    int removed = 0; IntPtr s = OpenClass();
    try {
      DevInfo d = NewInfo();
      for (uint i = 0; SetupDiEnumDeviceInfo(s, i, ref d); i++) {
        if (!Matches(s, ref d, id)) continue;
        Check(SetupDiCallClassInstaller(DIF_REMOVE, s, ref d), "DIF_REMOVE");
        removed++;
      }
    } finally { SetupDiDestroyDeviceInfoList(s); }
    return removed;
  }
}
'@
"#;

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub(super) struct DeviceNode {
        instance_id: String,
        present: bool,
        started: bool,
        problem: u32,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub(super) enum DeviceAction {
        Create,
        Keep,
        Enable(String),
        /// Every node is absent, so these stale nodes are removed before one is created.
        Recreate(Vec<String>),
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(super) enum ExitClass {
        Done,
        RebootRequired,
        Cancelled,
        Failed,
    }

    pub(super) fn classify_exit(code: Option<i32>) -> ExitClass {
        match code {
            Some(c) if DONE_CODES.contains(&c) => ExitClass::Done,
            Some(c) if REBOOT_CODES.contains(&c) => ExitClass::RebootRequired,
            Some(elevate::CANCELLED_CODE) => ExitClass::Cancelled,
            _ => ExitClass::Failed,
        }
    }

    /// Reuses any existing node, because a second node would add a second virtual adapter.
    pub(super) fn plan_device(nodes: &[DeviceNode]) -> DeviceAction {
        if nodes.iter().any(|n| n.started) {
            return DeviceAction::Keep;
        }
        match nodes.iter().find(|n| n.present) {
            Some(n) => DeviceAction::Enable(n.instance_id.clone()),
            None if nodes.is_empty() => DeviceAction::Create,
            None => DeviceAction::Recreate(nodes.iter().map(|n| n.instance_id.clone()).collect()),
        }
    }

    /// Parses `NODE|id|configret|status|problem`. A malformed line is an error, because reading
    /// it as "no device" would create a duplicate.
    fn parse_nodes(text: &str) -> Result<Vec<DeviceNode>, String> {
        text.lines()
            .filter_map(|l| l.trim().strip_prefix("NODE|"))
            .map(|l| {
                let fields: Vec<&str> = l.split('|').collect();
                let [id, cr, status, problem] = fields[..] else {
                    return Err(format!("unreadable device state: {l}"));
                };
                let num = |v: &str| {
                    v.parse::<u32>()
                        .map_err(|_| format!("unreadable device state: {l}"))
                };
                let (cr, status, problem) = (num(cr)?, num(status)?, num(problem)?);
                Ok(DeviceNode {
                    instance_id: id.to_string(),
                    present: cr == 0,
                    started: cr == 0 && status & DN_STARTED != 0 && problem == 0,
                    problem,
                })
            })
            .collect()
    }

    fn ps_codes(codes: &[i32]) -> String {
        let list: Vec<String> = codes.iter().map(i32::to_string).collect();
        format!("@({})", list.join(","))
    }

    /// Builds the elevated install body: seed `vdd_settings.xml`, grant Authenticated Users
    /// (SID `S-1-5-11`, locale-independent) Modify so a non-elevated Weylus can edit advertised
    /// modes, stage the driver, then apply `action` to the device node.
    pub(super) fn install_script(
        inf: &Path,
        settings: Option<&Path>,
        action: &DeviceAction,
    ) -> String {
        let inf = ps_quote(&inf.display().to_string());
        let id = ps_quote(HARDWARE_ID);
        let done = ps_codes(&DONE_CODES);
        let reboot = ps_codes(&REBOOT_CODES);
        let mut s = String::from(
            "$reboot = $false\n$vddDir = 'C:\\VirtualDisplayDriver'\nNew-Item -ItemType Directory -Force -Path $vddDir | Out-Null\n",
        );
        if let Some(settings) = settings {
            s.push_str(&format!(
                "if (-not (Test-Path \"$vddDir\\vdd_settings.xml\")) {{ Copy-Item {} \"$vddDir\\vdd_settings.xml\" -Force }}\n",
                ps_quote(&settings.display().to_string())
            ));
        }
        s.push_str("icacls $vddDir /grant '*S-1-5-11:(OI)(CI)M' | Out-Null\n");
        s.push_str(&format!(
            "pnputil /add-driver {inf} /install\n$addCode = $LASTEXITCODE\n\
             if ({done} -notcontains $addCode -and {reboot} -notcontains $addCode) {{ $script:code = $addCode; return }}\n\
             if ({reboot} -contains $addCode) {{ $reboot = $true }}\n"
        ));
        match action {
            DeviceAction::Create | DeviceAction::Recreate(_) => {
                if let DeviceAction::Recreate(stale) = action {
                    // A failed removal stops the script, so a stale node is never joined by a second one.
                    for instance in stale {
                        s.push_str(&format!(
                            "pnputil /remove-device {}\n$rmCode = $LASTEXITCODE\n\
                             if ({done} -notcontains $rmCode -and {reboot} -notcontains $rmCode) {{ $script:code = $rmCode; return }}\n\
                             if ({reboot} -contains $rmCode) {{ $reboot = $true }}\n",
                            ps_quote(instance)
                        ));
                    }
                }
                s.push_str(SETUP_HELPER);
                // The UAC prompt can sit open, so the state is read again right before creating.
                s.push_str(&format!(
                    "if ([WeylusMttDevice]::List({id}).Count -eq 0) {{ if ([WeylusMttDevice]::Create({id}, {inf})) {{ $reboot = $true }} }}\n"
                ));
            }
            DeviceAction::Keep => s.push_str("Write-Output 'Device node already running.'\n"),
            // Enable-PnpDevice handles the disabled root node that `pnputil /enable-device`
            // rejects with 1167. A failure here surfaces through the pipe check.
            DeviceAction::Enable(instance) => s.push_str(&format!(
                "Enable-PnpDevice -InstanceId {} -Confirm:$false\n",
                ps_quote(instance)
            )),
        }
        s.push_str("$script:code = if ($reboot) { 3010 } else { 0 }\n");
        s
    }

    /// Removes every device node first, then the driver packages, so no node keeps a package busy.
    pub(super) fn uninstall_script(oems: &[String]) -> String {
        let quoted: Vec<String> = oems.iter().map(|o| ps_quote(o)).collect();
        format!(
            "{helper}$reboot = $false\n$failed = 0\n\
             $removed = [WeylusMttDevice]::Remove({id})\n\
             Write-Output \"Removed $removed device node(s).\"\n\
             foreach ($oem in @({list})) {{\n\
             pnputil /delete-driver $oem /uninstall /force\n\
             $c = $LASTEXITCODE\n\
             if ({reboot} -contains $c) {{ $reboot = $true }} elseif ({done} -notcontains $c) {{ $failed = $c }}\n\
             }}\n\
             $script:code = if ($failed -ne 0) {{ $failed }} elseif ($reboot) {{ 3010 }} else {{ 0 }}\n",
            helper = SETUP_HELPER,
            id = ps_quote(HARDWARE_ID),
            list = quoted.join(","),
            reboot = ps_codes(&REBOOT_CODES),
            done = ps_codes(&DONE_CODES),
        )
    }

    /// Windows PowerShell 5.1 reads a BOM-less script as ANSI, which corrupts non-ASCII paths.
    fn write_ps1(path: &Path, script: &str) -> Result<(), String> {
        std::fs::write(path, format!("\u{FEFF}{script}"))
            .map_err(|e| format!("failed to write elevation script: {e}"))
    }

    /// Reads the device nodes without elevation. An error means the state is unknown, and the
    /// caller must not create a node.
    pub(super) fn query_nodes() -> Result<Vec<DeviceNode>, String> {
        let ps1 =
            std::env::temp_dir().join(format!("weylus-driver-query-{}.ps1", std::process::id()));
        let script = format!(
            "$ErrorActionPreference='Stop'\n{SETUP_HELPER}[WeylusMttDevice]::List({})\n",
            ps_quote(HARDWARE_ID)
        );
        write_ps1(&ps1, &script)?;
        let out = std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
            ])
            .arg(&ps1)
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        let _ = std::fs::remove_file(&ps1);
        let out = out.map_err(|e| format!("failed to query the display device: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "failed to query the display device: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        parse_nodes(&String::from_utf8_lossy(&out.stdout))
    }

    /// Runs a PowerShell `script` **elevated** (UAC prompt), returning `(exit_code, output)`.
    ///
    /// Driver (un)install needs admin. Rather than force the whole tray agent to run elevated,
    /// which would nag UAC on every launch and break the Run-key launch-on-login the app offers,
    /// only this operation elevates via ShellExecute "runas". An elevated child can't inherit our
    /// stdout pipe, so the script writes its transcript to a log we read back. `elevate::run` runs
    /// only the exact script bytes Weylus wrote.
    pub(super) fn elevated_ps(script: &str) -> Result<(Option<i32>, String), String> {
        let r = elevate::run(script)?;
        Ok((r.code, r.output))
    }

    /// True once the driver's control pipe opens. A busy pipe exists, so it counts as open.
    fn pipe_opens(timeout: Duration) -> bool {
        let start = Instant::now();
        loop {
            match std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(PIPE_PATH)
            {
                Ok(_) => return true,
                Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) => return true,
                Err(_) if start.elapsed() >= timeout => return false,
                Err(_) => std::thread::sleep(Duration::from_millis(200)),
            }
        }
    }

    pub(super) fn wait_for_pipe(class: ExitClass) -> bool {
        match class {
            ExitClass::Done => pipe_opens(PIPE_TIMEOUT),
            ExitClass::RebootRequired => pipe_opens(PIPE_TIMEOUT_REBOOT),
            ExitClass::Cancelled | ExitClass::Failed => false,
        }
    }

    fn describe_nodes(nodes: &[DeviceNode]) -> String {
        if nodes.is_empty() {
            return format!("no {HARDWARE_ID} device exists");
        }
        let states: Vec<String> = nodes
            .iter()
            .map(|n| match (n.started, n.present) {
                (true, _) => format!("{}: started", n.instance_id),
                (false, true) => format!("{}: Device Manager code {}", n.instance_id, n.problem),
                (false, false) => format!("{}: not present", n.instance_id),
            })
            .collect();
        states.join(", ")
    }

    pub(super) fn install_report(
        class: ExitClass,
        pipe_ready: bool,
        nodes: &[DeviceNode],
        output: &str,
    ) -> Result<String, String> {
        match class {
            ExitClass::Cancelled => Err(format!(
                "Driver install cancelled: the Windows elevation (UAC) prompt was declined.\n{output}"
            )),
            ExitClass::Failed => Err(format!("Driver install failed:\n{output}")),
            _ if pipe_ready => Ok(format!("Virtual display driver is running.\n{output}")),
            ExitClass::RebootRequired => Ok(format!(
                "Driver installed. Restart Windows to start the virtual display.\n{output}"
            )),
            ExitClass::Done => Err(format!(
                "Driver installed, but the virtual display did not start ({}). Its control pipe did not open.\n{output}",
                describe_nodes(nodes)
            )),
        }
    }

    pub(super) fn uninstall_report(
        class: ExitClass,
        remaining: &[DeviceNode],
        output: &str,
    ) -> Result<String, String> {
        match class {
            ExitClass::Cancelled => Err(format!(
                "Driver uninstall cancelled: the Windows elevation (UAC) prompt was declined.\n{output}"
            )),
            ExitClass::Failed => Err(format!("Driver uninstall failed:\n{output}")),
            ExitClass::RebootRequired => Ok(format!(
                "Driver uninstalled. Restart Windows to finish removing it.\n{output}"
            )),
            ExitClass::Done if remaining.is_empty() => {
                Ok(format!("Driver uninstalled.\n{output}"))
            }
            ExitClass::Done => Err(format!(
                "Driver package removed, but the device remains ({}).\n{output}",
                describe_nodes(remaining)
            )),
        }
    }

    /// Returns every `oemNN.inf` whose original name is the MTT VDD INF. Matching whole tokens
    /// keeps this locale-independent and stops it from deleting another vendor's package.
    pub(super) fn find_oem_infs(list: &str) -> Vec<String> {
        let list = list.replace("\r\n", "\n");
        list.split("\n\n")
            .filter(|block| {
                block
                    .split_whitespace()
                    .any(|t| t.eq_ignore_ascii_case(INF_NAME))
            })
            .filter_map(|block| block.split_whitespace().find(|t| is_oem_inf(t)))
            .map(str::to_string)
            .collect()
    }

    fn is_oem_inf(token: &str) -> bool {
        let lower = token.to_ascii_lowercase();
        lower
            .strip_prefix("oem")
            .and_then(|r| r.strip_suffix(".inf"))
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::path::PathBuf;

        fn node(id: &str, present: bool, started: bool, problem: u32) -> DeviceNode {
            DeviceNode {
                instance_id: id.into(),
                present,
                started,
                problem,
            }
        }

        #[test]
        fn exit_codes_map_to_outcomes() {
            for c in [0, 183, 259] {
                assert_eq!(classify_exit(Some(c)), ExitClass::Done);
            }
            for c in [1641, 3010] {
                assert_eq!(classify_exit(Some(c)), ExitClass::RebootRequired);
            }
            assert_eq!(classify_exit(Some(1223)), ExitClass::Cancelled);
            assert_eq!(classify_exit(Some(5)), ExitClass::Failed);
            assert_eq!(classify_exit(None), ExitClass::Failed);
        }

        #[test]
        fn parses_observed_disabled_and_started_states() {
            let nodes = parse_nodes(
                "noise\r\nNODE|ROOT\\DISPLAY\\0000|0|25175041|22\r\nNODE|ROOT\\DISPLAY\\0001|0|25174026|0\r\n",
            )
            .unwrap();
            assert_eq!(nodes[0], node(r"ROOT\DISPLAY\0000", true, false, 22));
            assert_eq!(nodes[1], node(r"ROOT\DISPLAY\0001", true, true, 0));
            assert!(parse_nodes("NODE|broken").is_err());
        }

        #[test]
        fn device_plan_never_duplicates_a_node() {
            assert_eq!(plan_device(&[]), DeviceAction::Create);
            let disabled = node(r"ROOT\DISPLAY\0000", true, false, 22);
            assert_eq!(
                plan_device(std::slice::from_ref(&disabled)),
                DeviceAction::Enable(r"ROOT\DISPLAY\0000".into())
            );
            let running = node(r"ROOT\DISPLAY\0001", true, true, 0);
            assert_eq!(plan_device(&[disabled, running]), DeviceAction::Keep);
            let phantom = node(r"ROOT\DISPLAY\0002", false, false, 0);
            assert_eq!(
                plan_device(std::slice::from_ref(&phantom)),
                DeviceAction::Recreate(vec![r"ROOT\DISPLAY\0002".into()])
            );
            let phantom2 = node(r"ROOT\DISPLAY\0004", false, false, 0);
            assert_eq!(
                plan_device(&[phantom.clone(), phantom2]),
                DeviceAction::Recreate(vec![
                    r"ROOT\DISPLAY\0002".into(),
                    r"ROOT\DISPLAY\0004".into()
                ])
            );
            let present = node(r"ROOT\DISPLAY\0003", true, false, 22);
            assert_eq!(
                plan_device(&[phantom, present]),
                DeviceAction::Enable(r"ROOT\DISPLAY\0003".into())
            );
        }

        #[test]
        fn quoting_doubles_every_single_quote_form() {
            assert_eq!(ps_quote("C:\\O'Neil"), "'C:\\O''Neil'");
            assert_eq!(ps_quote("a\u{2019}b"), "'a\u{2019}\u{2019}b'");
        }

        #[test]
        fn install_script_applies_only_the_planned_action() {
            let inf = Path::new(r"C:\Program Files\W'y\mttvdd.inf");
            let create = install_script(inf, None, &DeviceAction::Create);
            assert!(create.contains(r"pnputil /add-driver 'C:\Program Files\W''y\mttvdd.inf'"));
            assert!(create.contains("[WeylusMttDevice]::Create("));
            assert!(!create.contains("Enable-PnpDevice"));

            let enable = install_script(
                inf,
                None,
                &DeviceAction::Enable(r"ROOT\DISPLAY\0000".into()),
            );
            assert!(enable.contains(r"Enable-PnpDevice -InstanceId 'ROOT\DISPLAY\0000'"));
            assert!(!enable.contains("::Create("));

            let keep = install_script(inf, None, &DeviceAction::Keep);
            assert!(!keep.contains("::Create(") && !keep.contains("Enable-PnpDevice"));
        }

        #[test]
        fn recreate_script_removes_stale_nodes_before_creating_once() {
            let inf = Path::new(r"C:\x.inf");
            let ids = vec![r"ROOT\DISPLAY\0002".to_string(), r"ROOT\D'1".to_string()];
            let s = install_script(inf, None, &DeviceAction::Recreate(ids));
            let first = s
                .find(r"pnputil /remove-device 'ROOT\DISPLAY\0002'")
                .unwrap();
            let second = s.find(r"pnputil /remove-device 'ROOT\D''1'").unwrap();
            let list = s.find("::List(").unwrap();
            assert!(first < second && second < list);
            assert!(s.find("$script:code = $rmCode; return").unwrap() < list);
            assert_eq!(s.matches("::Create(").count(), 1);
            assert!(!s.contains("Enable-PnpDevice"));
            assert!(!install_script(inf, None, &DeviceAction::Create).contains("remove-device"));
        }

        #[test]
        fn generated_scripts_parse_in_windows_powershell() {
            let dir = std::env::temp_dir();
            let log = dir.join("weylus parse test.log");
            let inf = PathBuf::from(r"C:\Program Files\W'y\mttvdd.inf");
            let settings = PathBuf::from(r"C:\Program Files\W'y\vdd_settings.xml");
            let bodies = [
                install_script(&inf, Some(&settings), &DeviceAction::Create),
                install_script(
                    &inf,
                    None,
                    &DeviceAction::Enable(r"ROOT\DISPLAY\0000".into()),
                ),
                install_script(&inf, None, &DeviceAction::Keep),
                install_script(
                    &inf,
                    None,
                    &DeviceAction::Recreate(vec![r"ROOT\DISPLAY\0002".into(), "R'1".into()]),
                ),
                uninstall_script(&["oem27.inf".to_string()]),
                uninstall_script(&[]),
            ];
            for (i, body) in bodies.iter().enumerate() {
                let path = dir.join(format!("weylus-parse-test-{}-{i}.ps1", std::process::id()));
                write_ps1(&path, &elevate::wrapper(body, &log)).unwrap();
                let check = format!(
                    "$e=$null;$t=$null;[void][System.Management.Automation.Language.Parser]::ParseFile({},[ref]$t,[ref]$e);$e|%{{$_.Message}};exit $e.Count",
                    ps_quote(&path.display().to_string())
                );
                let out = std::process::Command::new("powershell")
                    .args(["-NoProfile", "-NonInteractive", "-Command", &check])
                    .output()
                    .unwrap();
                let _ = std::fs::remove_file(&path);
                assert!(
                    out.status.success(),
                    "script {i}: {}",
                    String::from_utf8_lossy(&out.stdout)
                );
            }
        }

        #[test]
        fn reports_require_a_verified_device() {
            let disabled = [node(r"ROOT\DISPLAY\0000", true, false, 22)];
            assert!(install_report(ExitClass::Done, true, &disabled, "").is_ok());
            let err = install_report(ExitClass::Done, false, &disabled, "").unwrap_err();
            assert!(err.contains("code 22"));
            assert!(install_report(ExitClass::RebootRequired, false, &disabled, "").is_ok());
            assert!(install_report(ExitClass::Cancelled, true, &disabled, "").is_err());
            assert!(uninstall_report(ExitClass::Done, &disabled, "").is_err());
            assert!(uninstall_report(ExitClass::Done, &[], "").is_ok());
        }

        #[test]
        fn finds_only_mtt_packages_from_real_output() {
            let list = "Microsoft PnP Utility\r\n\r\nPublished Name:     oem27.inf\r\nOriginal Name:      mttvdd.inf\r\nProvider Name:      MikeTheTech\r\n\r\nPublished Name:     oem3.inf\r\nOriginal Name:      nvdisplay.inf\r\nProvider Name:      NVIDIA\r\n\r\nNom publi\u{e9} :     oem40.inf\r\nNom d'origine :     MttVDD.inf\r\n";
            assert_eq!(find_oem_infs(list), ["oem27.inf", "oem40.inf"]);
        }

        /// Reads this machine's device state. Run with `--ignored`.
        #[test]
        #[ignore]
        fn live_query_is_read_only() {
            let nodes = query_nodes().unwrap();
            println!("{nodes:?} => {:?}", plan_device(&nodes));
        }
    }
}

#[tauri::command]
#[cfg(target_os = "windows")]
pub async fn install_driver(app: AppHandle) -> Result<String, String> {
    blocking(move || install_driver_blocking(app)).await
}

#[cfg(target_os = "windows")]
fn install_driver_blocking(app: AppHandle) -> Result<String, String> {
    let _op = DRIVER_OP.lock().unwrap_or_else(|e| e.into_inner());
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
    let action = driver_setup::plan_device(&driver_setup::query_nodes()?);
    let script = driver_setup::install_script(
        &inf,
        settings.exists().then_some(settings.as_path()),
        &action,
    );
    let (code, output) = driver_setup::elevated_ps(&script)?;
    let class = driver_setup::classify_exit(code);
    let pipe_ready = driver_setup::wait_for_pipe(class);
    // The node list only enriches the failure message, so a failed query must not hide the result.
    let nodes = driver_setup::query_nodes().unwrap_or_default();
    driver_setup::install_report(class, pipe_ready, &nodes, &output)
}

#[tauri::command(async)]
#[cfg(not(target_os = "windows"))]
pub fn install_driver(_app: AppHandle) -> Result<String, String> {
    Err("Driver install is Windows-only.".into())
}

#[tauri::command]
#[cfg(target_os = "windows")]
pub async fn uninstall_driver() -> Result<String, String> {
    blocking(uninstall_driver_blocking).await
}

#[cfg(target_os = "windows")]
fn uninstall_driver_blocking() -> Result<String, String> {
    let _op = DRIVER_OP.lock().unwrap_or_else(|e| e.into_inner());
    let (_, list) = pnputil(&["/enum-drivers"])?;
    let oems = driver_setup::find_oem_infs(&list);
    if oems.is_empty() && driver_setup::query_nodes()?.is_empty() {
        return Ok("Driver not installed.".into());
    }
    let (code, output) = driver_setup::elevated_ps(&driver_setup::uninstall_script(&oems))?;
    let class = driver_setup::classify_exit(code);
    let remaining = driver_setup::query_nodes()?;
    driver_setup::uninstall_report(class, &remaining, &output)
}

#[tauri::command(async)]
#[cfg(not(target_os = "windows"))]
pub fn uninstall_driver() -> Result<String, String> {
    Err("Driver uninstall is Windows-only.".into())
}

// ── Auto-start (start server on launch) ─────────────────────────────────────────

#[tauri::command(async)]
pub fn get_auto_start(state: State<SharedState>) -> bool {
    state.inner.lock().unwrap().config.auto_start
}

#[tauri::command(async)]
pub fn set_auto_start(value: bool, state: State<SharedState>) {
    let mut inner = state.inner.lock().unwrap();
    inner.config.auto_start = value;
    config::write_config(&inner.config);
}

// ── Launch on login (OS autostart, via plugin) ──────────────────────────────────

#[tauri::command(async)]
pub fn get_launch_on_login(app: AppHandle) -> Result<bool, String> {
    app.autolaunch().is_enabled().map_err(|e| e.to_string())
}

#[tauri::command(async)]
pub fn set_launch_on_login(value: bool, app: AppHandle) -> Result<(), String> {
    let mgr = app.autolaunch();
    if value {
        mgr.enable().map_err(|e| e.to_string())
    } else {
        mgr.disable().map_err(|e| e.to_string())
    }
}

// ── Cursor-barrier status ────────────────────────────────────────────────────────

#[tauri::command(async)]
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

#[tauri::command(async)]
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

#[tauri::command(async)]
#[cfg(not(target_os = "windows"))]
pub fn list_monitors() -> Vec<MonitorInfo> {
    vec![]
}

#[cfg(test)]
mod tests {
    use super::blocking;

    #[test]
    fn blocking_passes_results_and_reports_a_panic_as_an_error() {
        let ok = tauri::async_runtime::block_on(blocking(|| Ok::<_, String>(7)));
        assert_eq!(ok, Ok(7));
        let err =
            tauri::async_runtime::block_on(blocking(|| -> Result<(), String> { panic!("x") }));
        assert!(err.unwrap_err().starts_with("background task failed"));
    }
}
