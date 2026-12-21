//! Event-driven adb device watcher + zero-touch connect orchestration (D8).
//!
//! Detection is push-based via adb's `host:track-devices` host service: we open
//! the adb server socket (127.0.0.1:5037) directly and adb streams a device-state
//! update every time a device plugs/unplugs or changes state. **No polling, no
//! "Refresh" button** — a plug-in fires instantly (BUILD-SPEC "PC agent").
//!
//! On each transition of a device to the ready (`device`) state this orchestrates
//! the zero-touch connect:
//!   - **known serial with `auto_connect` on** → reverse tunnel, install the shell if
//!     missing, and launch it in the remembered role. Zero clicks.
//!   - **known serial with `auto_connect` off** → nothing is sent to the device.
//!   - **unknown serial** (no Profile) → nothing is sent to the device; a one-time
//!     [`DeviceEvent::NewDevice`] prompt event fires. The UI later calls
//!     [`resolve_new_device`] to persist the chosen preset and open the shell.
//!
//! This module holds **no UI logic** — it exposes a callback of [`DeviceEvent`]s
//! plus the [`resolve_new_device`] API so the Tauri panel can drive it.

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tracing::{debug, error, info, warn};

use super::adb::{self, ReverseTunnel};
use crate::profile::{Input, Profile, ProfileStore, Source};

/// The adb server always listens here for host-protocol clients.
const ADB_SERVER_ADDR: &str = "127.0.0.1:5037";

/// Events the watcher emits to whatever UI layer drives it.
#[derive(Debug, Clone)]
pub enum DeviceEvent {
    /// A known device (has a saved Profile) came online and was auto-connected
    /// in its remembered role. Carries the serial and a human label.
    Connected { serial: String, label: String },
    /// An unknown device (no Profile) came online. Nothing was sent to it; the UI shows a
    /// one-time role prompt and calls [`resolve_new_device`] with the choice.
    NewDevice { serial: String, label: String },
    /// A known device came online with auto-connect off, so nothing was sent to it.
    Waiting { serial: String },
    /// A previously-seen device left (unplugged / went offline).
    Disconnected { serial: String },
    /// A device is plugged in but not usable (`unauthorized`/`offline`/no-permissions) — it
    /// never reaches the `device` state, so nothing auto-connects. Surfaced (with adb's raw
    /// `state`) so the UI can tell the user to e.g. accept the on-device USB-debugging prompt,
    /// instead of the plug-in silently doing nothing.
    Unusable { serial: String, state: String },
    /// No `adb` is available on this system, so device auto-detection can't run at all. Emitted
    /// once at watcher start; the UI should tell the user to install platform-tools.
    AdbUnavailable,
    /// Auto-connect failed for `serial` (adb reverse / launch error). Surfaced so
    /// the UI can show it; the device stays known and will retry on next plug-in.
    Error { serial: String, message: String },
}

/// The web port the reverse tunnel forwards, plus optional APK path for D13
/// auto-install. Owned by whoever starts the watcher.
#[derive(Clone)]
pub struct WatcherConfig {
    pub web_port: Arc<AtomicU16>,
    /// The server's access code, handed to the shell so zero-touch connect still works with one.
    pub access_code: Arc<std::sync::Mutex<Option<String>>>,
    /// Path to `com.weylus.shell` APK to auto-install if missing (D13). `None`
    /// skips install — dev runs without a bundled APK; the Tauri installer sets it.
    pub apk_path: Option<String>,
}

/// A running watcher. Dropping it stops the background thread.
pub struct DeviceWatcher {
    running: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
    // Established tunnels, keyed by serial, kept alive for the session. Dropping a
    // tunnel tears down the adb reverse. ponytail: never GC'd on unplug within a
    // run — a tunnel to a gone device is harmless (adb no-ops it); re-plug replaces
    // it. Upgrade: drop on Disconnected if stale tunnels ever matter.
    tunnels: Arc<std::sync::Mutex<HashMap<String, ReverseTunnel>>>,
    config: WatcherConfig,
}

impl DeviceWatcher {
    /// Start watching. `on_event` fires on the watcher thread for every device
    /// event; keep it cheap / offload heavy UI work. Returns immediately.
    pub fn start(config: WatcherConfig, on_event: impl Fn(DeviceEvent) + Send + 'static) -> Self {
        let running = Arc::new(AtomicBool::new(true));
        let tunnels = Arc::new(std::sync::Mutex::new(HashMap::new()));
        let handle = {
            let running = running.clone();
            let tunnels = tunnels.clone();
            let config = config.clone();
            std::thread::spawn(move || {
                watch_loop(config, running, tunnels, on_event);
            })
        };
        Self {
            running,
            handle: Some(handle),
            tunnels,
            config,
        }
    }

    /// Opens the shell on `serial` in its saved role, or the Drawing default.
    pub fn open_app(&self, serial: &str) -> io::Result<()> {
        let profile = if ProfileStore::exists(serial) {
            ProfileStore::load(serial)
        } else {
            Profile::drawing()
        };
        establish_and_launch(&self.config, serial, &profile, &self.tunnels)
    }

    /// Saves `profile` and reloads the running stream with it. Returns `false`, saving nothing,
    /// when the shell is not in the foreground. The client ignores an unchanged URL.
    pub fn apply_profile(&self, serial: &str, profile: &Profile) -> io::Result<bool> {
        if !adb::is_app_foreground(serial, "com.weylus.shell")? {
            return Ok(false);
        }
        ProfileStore::save(serial, profile)?;
        ensure_virtual_display(serial, profile);
        adb::open_app(serial, &shell_url(&self.config, serial, profile))?;
        Ok(true)
    }

    /// Persist the user's chosen preset for a newly-seen device and re-launch the shell in that
    /// role if the device is reachable. After this the device is "known" and never prompts again.
    pub fn resolve_new_device(&self, serial: &str, preset: &Profile) -> io::Result<()> {
        ProfileStore::save(serial, preset)?;
        // Choosing a role is the user asking for the app, so this one may install it.
        establish_and_launch(&self.config, serial, preset, &self.tunnels)
    }

    /// Turns opening the shell on plug-in on or off for `serial`, keeping the rest of its profile.
    pub fn set_auto_connect(&self, serial: &str, on: bool) -> io::Result<()> {
        let mut profile = ProfileStore::load(serial);
        profile.auto_connect = on;
        ProfileStore::save(serial, &profile)
    }

    /// Moves every connected device to the current port and access code. Only a shell already in
    /// the foreground is re-launched, so this never opens the app by itself.
    pub fn refresh_connected(&self) {
        let serials: Vec<String> = self.tunnels.lock().unwrap().keys().cloned().collect();
        for serial in serials {
            let port = self.config.web_port.load(Ordering::Relaxed);
            let refreshed = replace_tunnel(&self.tunnels, &serial, || {
                ReverseTunnel::establish(&serial, port)
            })
            .and_then(|()| {
                if adb::is_app_foreground(&serial, "com.weylus.shell")? {
                    let profile = ProfileStore::load(&serial);
                    adb::open_app(&serial, &shell_url(&self.config, &serial, &profile))?;
                }
                Ok(())
            });
            if let Err(e) = refreshed {
                warn!("Could not move {serial} to the new server settings: {e}");
            }
        }
    }
}

impl Drop for DeviceWatcher {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        // The watch thread blocks on a socket read; it will notice `running` on
        // the next update or when the (short) read timeout elapses. Don't join
        // forever — detach if it's mid-read. ponytail: bounded via read timeout
        // below; a hard interrupt would need a second signalling socket, YAGNI.
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

/// Connect + reconnect loop. Re-establishes the track-devices stream if the adb
/// server restarts (e.g. `adb kill-server`), with a small backoff.
fn watch_loop(
    config: WatcherConfig,
    running: Arc<AtomicBool>,
    tunnels: Arc<std::sync::Mutex<HashMap<String, ReverseTunnel>>>,
    on_event: impl Fn(DeviceEvent),
) {
    // No adb at all → detection can never work. Say so once (the retry loop below still spins,
    // so it recovers automatically if adb is installed later) instead of silently doing nothing.
    if !adb::adb_available() {
        warn!(
            "adb not found; device auto-detection is disabled until platform-tools is installed."
        );
        on_event(DeviceEvent::AdbUnavailable);
    }
    // Ensure a server exists before we try to connect to its socket.
    if let Err(e) = adb::start_server() {
        warn!("adb start-server failed; device watcher may not connect: {e}");
    }
    // Last-seen ready state per serial, so we only act on transitions.
    let mut ready: HashMap<String, bool> = HashMap::new();
    while running.load(Ordering::Relaxed) {
        match track_devices_once(&config, &running, &tunnels, &mut ready, &on_event) {
            Ok(()) => {} // clean stop (running went false)
            Err(e) => {
                if running.load(Ordering::Relaxed) {
                    debug!("track-devices stream ended ({e}); retrying in 1s.");
                    // The server may have been killed; try to bring it back.
                    let _ = adb::start_server();
                    std::thread::sleep(Duration::from_secs(1));
                }
            }
        }
    }
    debug!("Device watcher stopped.");
}

/// One connection's lifetime: open the adb socket, request track-devices, then
/// pump updates until the stream closes or `running` clears.
fn track_devices_once(
    config: &WatcherConfig,
    running: &AtomicBool,
    tunnels: &std::sync::Mutex<HashMap<String, ReverseTunnel>>,
    ready: &mut HashMap<String, bool>,
    on_event: &impl Fn(DeviceEvent),
) -> io::Result<()> {
    let mut stream = TcpStream::connect(ADB_SERVER_ADDR)?;
    // Short read timeout so `running` (set on Drop) is observed promptly even when
    // idle — the alternative (block forever) would hang shutdown.
    stream.set_read_timeout(Some(Duration::from_millis(500)))?;
    send_request(&mut stream, "host:track-devices")?;
    read_okay(&mut stream)?;
    info!("adb track-devices watching for device changes (event-driven, no polling).");

    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        if !running.load(Ordering::Relaxed) {
            return Ok(());
        }
        match stream.read(&mut chunk) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "adb closed stream",
                ))
            }
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                // Drain every complete length-prefixed frame currently buffered.
                while let Some((devices, consumed)) = parse_track_frame(&buf) {
                    buf.drain(..consumed);
                    handle_update(config, tunnels, ready, &devices, on_event);
                }
            }
            Err(e)
                if e.kind() == io::ErrorKind::WouldBlock || e.kind() == io::ErrorKind::TimedOut =>
            {
                continue; // idle tick — loop re-checks `running`
            }
            Err(e) => return Err(e),
        }
    }
}

/// Diff a fresh device list against last-seen state and act on transitions.
fn handle_update(
    config: &WatcherConfig,
    tunnels: &std::sync::Mutex<HashMap<String, ReverseTunnel>>,
    ready: &mut HashMap<String, bool>,
    devices: &[(String, String)],
    on_event: &impl Fn(DeviceEvent),
) {
    let now: HashMap<&str, &str> = devices
        .iter()
        .map(|(s, st)| (s.as_str(), st.as_str()))
        .collect();

    // Disconnects: serials we knew as ready that are gone or no longer ready.
    let gone: Vec<String> = ready
        .iter()
        .filter(|(s, &was)| was && now.get(s.as_str()) != Some(&"device"))
        .map(|(s, _)| s.clone())
        .collect();
    for serial in gone {
        ready.insert(serial.clone(), false);
        tunnels.lock().unwrap().remove(&serial);
        on_event(DeviceEvent::Disconnected { serial });
    }

    // New readies: serials now `device` that weren't ready before.
    for (serial, state) in devices {
        let seen = ready.contains_key(serial);
        let was_ready = ready.get(serial).copied().unwrap_or(false);
        let is_ready = state == "device";
        ready.insert(serial.clone(), is_ready);
        if is_ready && !was_ready {
            connect_ready_device(config, tunnels, serial, on_event);
        } else if !seen && !is_ready {
            // Newly-plugged but not usable (unauthorized/offline). Surface the raw state so the
            // UI can prompt the user rather than the device silently doing nothing.
            on_event(DeviceEvent::Unusable {
                serial: serial.clone(),
                state: state.clone(),
            });
        }
    }
}

/// The zero-touch orchestration for one device that just became ready.
fn connect_ready_device(
    config: &WatcherConfig,
    tunnels: &std::sync::Mutex<HashMap<String, ReverseTunnel>>,
    serial: &str,
    on_event: &impl Fn(DeviceEvent),
) {
    // Nothing reaches a device you have not set up or not turned auto-connect on for: no install
    // request, no tunnel, no launch. Every adb device you plug in would get them otherwise.
    if !ProfileStore::exists(serial) {
        on_event(DeviceEvent::NewDevice {
            serial: serial.to_string(),
            label: device_label(serial),
        });
        return;
    }
    let profile = ProfileStore::load(serial);
    if !profile.auto_connect {
        on_event(DeviceEvent::Waiting {
            serial: serial.to_string(),
        });
        return;
    }

    match establish_and_launch(config, serial, &profile, tunnels) {
        Ok(()) => {
            on_event(DeviceEvent::Connected {
                serial: serial.to_string(),
                label: device_label(serial),
            });
        }
        Err(e) => {
            error!("Zero-touch connect failed for {serial}: {e}");
            on_event(DeviceEvent::Error {
                serial: serial.to_string(),
                message: e.to_string(),
            });
        }
    }
}

/// Drops the old tunnel first, because dropping a tunnel removes the device's reverse on its port.
fn replace_tunnel<T>(
    tunnels: &std::sync::Mutex<HashMap<String, T>>,
    serial: &str,
    establish: impl FnOnce() -> io::Result<T>,
) -> io::Result<()> {
    let mut tunnels = tunnels.lock().unwrap();
    tunnels.remove(serial);
    tunnels.insert(serial.to_string(), establish()?);
    Ok(())
}

/// Reverse-tunnel + (optional) install + launch the shell in `profile`'s role.
fn establish_and_launch(
    config: &WatcherConfig,
    serial: &str,
    profile: &Profile,
    tunnels: &std::sync::Mutex<HashMap<String, ReverseTunnel>>,
) -> io::Result<()> {
    let port = config.web_port.load(Ordering::Relaxed);
    replace_tunnel(tunnels, serial, || ReverseTunnel::establish(serial, port))?;

    ensure_virtual_display(serial, profile);
    if matches!(profile.source, Source::Virtual | Source::VirtualSole) {
        // Armed until the client connects; the websocket handler releases the cursor.
        crate::virtual_display::lock_out_cursor();
    }

    // D13: auto-install the shell if `pm list packages` shows it missing and we
    // have an APK to push. Missing APK path (dev / pure-LAN) → skip; open_app
    // below will just error if the shell truly isn't there.
    if let Some(apk) = &config.apk_path {
        match adb::installed_version_code(serial, "com.weylus.shell") {
            Ok(None) => {
                info!("com.weylus.shell missing on {serial}; installing {apk}.");
                adb::install_apk(serial, apk)?;
            }
            Ok(Some(v)) if v < adb::SHELL_VERSION_CODE => {
                info!(
                    "com.weylus.shell v{v} on {serial} older than bundled v{}; upgrading.",
                    adb::SHELL_VERSION_CODE
                );
                adb::install_apk(serial, apk)?;
            }
            Ok(Some(_)) => {} // up to date
            Err(e) => warn!("Could not read installed shell version on {serial}: {e}"),
        }
    }

    adb::open_app(serial, &shell_url(config, serial, profile))
}

/// Honors the profile's `source` axis (D6): a virtual profile wants the stream to come from the
/// Weylus virtual monitor, so create it (at the profile's mode) before launching. The client is
/// pointed at it via `?capturable=` in shell_url.
/// ponytail: VirtualSole ("only output") is treated like Virtual here — we do NOT auto-disable
/// the real monitors (that would black out the desktop unprompted); add that behind an explicit
/// confirm if a true headless mode is wanted.
fn ensure_virtual_display(serial: &str, profile: &Profile) {
    if matches!(profile.source, Source::Virtual | Source::VirtualSole) {
        use crate::virtual_display::{self, VirtualDisplayConfig, VirtualDisplayResult};
        let vd = VirtualDisplayConfig {
            width: profile.video.width,
            height: profile.video.height,
            refresh_rate: profile.video.fps,
        };
        if let VirtualDisplayResult::Error(e) = virtual_display::enable(&vd) {
            warn!("Failed to enable virtual display for {serial}: {e}");
        }
    }
}

/// Build the loopback URL handed to the shell, carrying the Profile's role and the access code: a
/// device the user authorized for USB debugging is trusted with it (BUILD-SPEC open question #4).
fn shell_url(config: &WatcherConfig, serial: &str, profile: &Profile) -> String {
    let port = config.web_port.load(Ordering::Relaxed);
    // The PC owns the session's video + input axes (D6). Carry them so the client
    // applies the Profile instead of its own sliders/checkboxes — a single, PC-side
    // source of truth. `lib.ts` reads ?w/?h/?fps/?input and hides the now-redundant
    // controls; a standalone LAN browser (no params) keeps them editable.
    let v = &profile.video;
    let input = match profile.input {
        Input::None => "none",
        Input::Pointer => "pointer",
        Input::Stylus => "stylus",
    };
    // The native client echoes the serial back when its panel saves settings to this profile.
    let serial: String = url::form_urlencoded::byte_serialize(serial.as_bytes()).collect();
    let mut url = format!(
        "http://127.0.0.1:{port}/?role={}&w={}&h={}&fps={}&input={}&link=usb&serial={serial}",
        profile.role_url_param(),
        v.width,
        v.height,
        v.fps,
        input,
    );
    if let Some(code) = config.access_code.lock().unwrap().as_deref() {
        url.push_str("&access_code=");
        url.extend(url::form_urlencoded::byte_serialize(code.as_bytes()));
    }
    // Virtual sources: point the client at the virtual monitor so it streams that
    // instead of the primary (the source axis isn't otherwise carried in the URL).
    if matches!(profile.source, Source::Virtual | Source::VirtualSole) {
        // Match by kind: Windows renumbers the virtual display whenever the device restarts.
        let _ = crate::virtual_display::wait_for_virtual_capturable_hint(
            std::time::Duration::from_millis(1500),
        );
        url.push_str("&capturable=virtual");
    } else if let Some(mon) = &profile.monitor {
        url.push_str(&format!("&capturable={mon}"));
    }
    url
}

/// Best-effort human label (`model (serial)`), falling back to the serial.
fn device_label(serial: &str) -> String {
    adb::list_devices()
        .ok()
        .and_then(|devs| devs.into_iter().find(|d| d.serial == serial))
        .map(|d| d.label())
        .unwrap_or_else(|| serial.to_string())
}

// ── adb host-protocol wire helpers ──────────────────────────────────────────────

/// Send a host-service request: `%04x` hex length prefix + the ASCII payload.
fn send_request(stream: &mut TcpStream, req: &str) -> io::Result<()> {
    let framed = format!("{:04x}{}", req.len(), req);
    stream.write_all(framed.as_bytes())
}

/// Read the 4-byte `OKAY`/`FAIL` status that follows a host request. On `FAIL`
/// the server sends a length-prefixed reason, which we surface.
fn read_okay(stream: &mut TcpStream) -> io::Result<()> {
    let mut status = [0u8; 4];
    read_exact_untimed(stream, &mut status)?;
    match &status {
        b"OKAY" => Ok(()),
        b"FAIL" => {
            let mut len = [0u8; 4];
            read_exact_untimed(stream, &mut len)?;
            let n =
                usize::from_str_radix(std::str::from_utf8(&len).unwrap_or("0"), 16).unwrap_or(0);
            let mut msg = vec![0u8; n];
            let _ = read_exact_untimed(stream, &mut msg);
            Err(io::Error::new(
                io::ErrorKind::Other,
                format!("adb host request failed: {}", String::from_utf8_lossy(&msg)),
            ))
        }
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unexpected adb status: {:?}", status),
        )),
    }
}

/// `read_exact` that transparently retries on the read-timeout the watcher sets
/// (the handshake bytes arrive promptly; a timeout here just means "keep waiting").
fn read_exact_untimed(stream: &mut TcpStream, buf: &mut [u8]) -> io::Result<()> {
    let mut filled = 0;
    while filled < buf.len() {
        match stream.read(&mut buf[filled..]) {
            Ok(0) => return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "adb closed")),
            Ok(n) => filled += n,
            Err(e)
                if e.kind() == io::ErrorKind::WouldBlock || e.kind() == io::ErrorKind::TimedOut =>
            {
                continue
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Parse one `%04x`-length-prefixed track-devices frame from the front of `buf`.
///
/// Returns `Some((devices, bytes_consumed))` when a whole frame is present (a
/// 4-hex-digit length header followed by that many payload bytes of
/// `serial\tstate\n` lines), else `None` (need more bytes). The payload can be
/// empty (length `0000`) meaning "no devices", which is a valid frame.
fn parse_track_frame(buf: &[u8]) -> Option<(Vec<(String, String)>, usize)> {
    if buf.len() < 4 {
        return None;
    }
    let len = usize::from_str_radix(std::str::from_utf8(&buf[..4]).ok()?, 16).ok()?;
    let end = 4 + len;
    if buf.len() < end {
        return None;
    }
    let payload = std::str::from_utf8(&buf[4..end]).ok()?;
    let devices = payload
        .lines()
        .filter_map(|line| {
            let line = line.trim_end();
            if line.is_empty() {
                return None;
            }
            // adb separates serial and state with a tab; tolerate whitespace.
            let mut it = line.split_whitespace();
            let serial = it.next()?.to_string();
            let state = it.next().unwrap_or("").to_string();
            Some((serial, state))
        })
        .collect();
    Some((devices, end))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The track-devices frame parser is the part most likely to break: feed it
    /// raw bytes and assert it yields the right serial/state list and consumes
    /// exactly one frame at a time.
    #[test]
    fn parses_length_prefixed_frames() {
        // Two device lines. Payload length in hex prefixes the bytes.
        let payload = "ABC123\tdevice\n99887766\tunauthorized\n";
        let frame = format!("{:04x}{}", payload.len(), payload);

        let (devices, consumed) = parse_track_frame(frame.as_bytes()).unwrap();
        assert_eq!(consumed, frame.len());
        assert_eq!(
            devices,
            vec![
                ("ABC123".to_string(), "device".to_string()),
                ("99887766".to_string(), "unauthorized".to_string()),
            ]
        );

        // Empty frame ("0000") is valid and means "no devices".
        let (empty, consumed) = parse_track_frame(b"0000").unwrap();
        assert!(empty.is_empty());
        assert_eq!(consumed, 4);

        // Partial header / partial payload → need more bytes, no panic.
        assert!(parse_track_frame(b"00").is_none());
        assert!(parse_track_frame(b"0010short").is_none());

        // Two frames back-to-back: only the first is consumed per call.
        let p1 = "AAA\tdevice\n";
        let p2 = "BBB\toffline\n";
        let two = format!("{:04x}{}{:04x}{}", p1.len(), p1, p2.len(), p2);
        let (d1, c1) = parse_track_frame(two.as_bytes()).unwrap();
        assert_eq!(d1, vec![("AAA".to_string(), "device".to_string())]);
        let (d2, _) = parse_track_frame(&two.as_bytes()[c1..]).unwrap();
        assert_eq!(d2, vec![("BBB".to_string(), "offline".to_string())]);
    }

    #[test]
    fn replacing_a_tunnel_drops_the_old_one_before_establishing() {
        use std::cell::RefCell;
        use std::rc::Rc;

        struct Tracked(Rc<RefCell<Vec<&'static str>>>);
        impl Drop for Tracked {
            fn drop(&mut self) {
                self.0.borrow_mut().push("removed");
            }
        }

        let log = Rc::new(RefCell::new(Vec::new()));
        let tunnels = std::sync::Mutex::new(HashMap::new());
        tunnels
            .lock()
            .unwrap()
            .insert("tablet".to_string(), Tracked(log.clone()));

        replace_tunnel(&tunnels, "tablet", || {
            log.borrow_mut().push("established");
            Ok(Tracked(log.clone()))
        })
        .unwrap();
        assert_eq!(*log.borrow(), ["removed", "established"]);
        assert!(tunnels.lock().unwrap().contains_key("tablet"));

        let failed = replace_tunnel(&tunnels, "tablet", || Err(io::Error::other("no device")));
        assert!(failed.is_err());
        assert!(tunnels.lock().unwrap().is_empty());
    }
}
