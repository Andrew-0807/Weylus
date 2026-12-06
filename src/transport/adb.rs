//! Android USB transport via `adb`.
//!
//! `adb` (part of the Android platform-tools)
//! can forward a TCP port from a USB-connected device back to the host with
//! `adb reverse tcp:<port> tcp:<port>`. Once that tunnel exists the tablet's
//! browser can reach Weylus at `http://127.0.0.1:<web_port>` with no Wi-Fi at
//! all, which is both faster and more reliable than a wireless link.
//!
//! Everything here shells out to the `adb` binary on `PATH`; we intentionally do
//! not depend on a Rust adb client so behaviour matches the user's own
//! `adb` install. Calls are synchronous and quick, so the FLTK GUI can invoke
//! them directly from button callbacks.

use std::io;
use std::process::{Command, Output};

use tracing::{debug, warn};

/// A single device as reported by `adb devices -l`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdbDevice {
    /// Device serial — the selector passed to `adb -s <serial>`.
    pub serial: String,
    /// Connection state reported by adb (`device`, `unauthorized`, `offline`, …).
    pub state: String,
    /// Human-readable model string, if adb reported one.
    pub model: Option<String>,
}

impl AdbDevice {
    /// True when the device is fully authorized and usable (`state == "device"`).
    pub fn is_ready(&self) -> bool {
        self.state == "device"
    }

    /// A label suitable for a dropdown: `model (serial)`, or just the serial.
    pub fn label(&self) -> String {
        match &self.model {
            Some(m) if !m.is_empty() => format!("{m} ({})", self.serial),
            _ => self.serial.clone(),
        }
    }
}

/// Build an `adb` command, suppressing the console-window flash on Windows.
///
/// Uses the `WEYLUS_ADB` env var if set (the desktop app points this at its bundled adb
/// sidecar so a clean machine with no platform-tools still works), otherwise `adb` on PATH.
fn adb_command() -> Command {
    let exe = std::env::var("WEYLUS_ADB").unwrap_or_else(|_| "adb".to_string());
    let mut cmd = Command::new(exe);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW — otherwise every adb call flashes a console window.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Whether an `adb` binary is available on `PATH`.
pub fn adb_available() -> bool {
    adb_command()
        .arg("version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Enumerate attached devices via `adb devices -l`.
///
/// Returns every device adb reports, including `unauthorized`/`offline` ones so
/// the UI can surface why a device is not usable. Callers should filter with
/// [`AdbDevice::is_ready`] before establishing a tunnel.
pub fn list_devices() -> io::Result<Vec<AdbDevice>> {
    let output = adb_command().args(["devices", "-l"]).output()?;
    check_status(&output, "adb devices")?;
    Ok(parse_devices(&String::from_utf8_lossy(&output.stdout)))
}

/// Parse the stdout of `adb devices -l` into structured devices.
fn parse_devices(stdout: &str) -> Vec<AdbDevice> {
    let mut devices = Vec::new();
    for line in stdout.lines() {
        let line = line.trim();
        // Skip the header line and any blank lines / daemon chatter.
        if line.is_empty() || line.starts_with("List of devices") {
            continue;
        }
        let mut fields = line.split_whitespace();
        let serial = match fields.next() {
            Some(s) => s.to_string(),
            None => continue,
        };
        let state = match fields.next() {
            Some(s) => s.to_string(),
            None => continue,
        };
        // Remaining fields are `key:value` pairs; pull out the model for a label.
        let mut model = None;
        for field in fields {
            if let Some(v) = field.strip_prefix("model:") {
                model = Some(v.replace('_', " "));
                break;
            }
        }
        devices.push(AdbDevice {
            serial,
            state,
            model,
        });
    }
    devices
}

/// An active `adb reverse` tunnel, torn down automatically on drop.
pub struct ReverseTunnel {
    serial: String,
    port: u16,
}

impl ReverseTunnel {
    /// Set up `adb -s <serial> reverse tcp:<port> tcp:<port>`.
    ///
    /// After this succeeds the device can reach the host's `127.0.0.1:<port>`.
    /// The Weylus web server must be bound somewhere that includes loopback
    /// (the default `0.0.0.0` does) for the forwarded connection to be accepted.
    pub fn establish(serial: &str, port: u16) -> io::Result<Self> {
        let spec = format!("tcp:{port}");
        // Remove pre-existing reverse tunnel on this port if present (e.g. from a prior crashed run)
        let _ = adb_command()
            .args(["-s", serial, "reverse", "--remove", &spec])
            .output();
        let output = adb_command()
            .args(["-s", serial, "reverse", &spec, &spec])
            .output()?;
        check_status(&output, "adb reverse")?;
        debug!("Established adb reverse {spec} for device {serial}.");
        Ok(Self {
            serial: serial.to_string(),
            port,
        })
    }

    /// Serial of the device this tunnel targets.
    pub fn serial(&self) -> &str {
        &self.serial
    }

    /// Host/device port forwarded by this tunnel.
    pub fn port(&self) -> u16 {
        self.port
    }

    fn remove(&self) {
        let spec = format!("tcp:{}", self.port);
        match adb_command()
            .args(["-s", &self.serial, "reverse", "--remove", &spec])
            .output()
        {
            Ok(o) if o.status.success() => {
                debug!("Removed adb reverse {spec} for device {}.", self.serial)
            }
            Ok(o) => warn!(
                "Failed to remove adb reverse {spec}: {}",
                String::from_utf8_lossy(&o.stderr).trim()
            ),
            Err(e) => warn!("Failed to run adb to remove reverse {spec}: {e}"),
        }
    }
}

impl Drop for ReverseTunnel {
    fn drop(&mut self) {
        self.remove();
    }
}

/// Open `url` in the device's default browser via `am start`.
///
/// Because USB debugging is already enabled for the reverse tunnel, we can ask
/// Android to launch a VIEW intent for the loopback URL the tunnel exposes
/// (`http://127.0.0.1:<port>`), so the tablet's browser opens Weylus without the
/// user typing anything. Uses `am start -a android.intent.action.VIEW -d <url>`.
pub fn open_url(serial: &str, url: &str) -> io::Result<()> {
    // `adb shell` runs the command through the *device's* shell, which treats an
    // unquoted `&` (present in multi-param URLs like `?role=x&capturable=y`) as a
    // background operator and truncates the URL. Single-quote it so it arrives whole.
    let quoted = format!("'{url}'");
    let output = adb_command()
        .args([
            "-s",
            serial,
            "shell",
            "am",
            "start",
            "-a",
            "android.intent.action.VIEW",
            "-d",
            &quoted,
        ])
        .output()?;
    check_status(&output, "adb shell am start")?;
    // `am start` prints "Error: ..." to stdout while still exiting 0 when no
    // activity can handle the intent (e.g. no browser installed); surface that.
    let stdout = String::from_utf8_lossy(&output.stdout);
    if stdout.contains("Error:") {
        return Err(io::Error::new(
            io::ErrorKind::Other,
            format!("am start could not open {url}: {}", stdout.trim()),
        ));
    }
    debug!("Opened {url} on device {serial}.");
    Ok(())
}

/// Launch the Weylus Android shell directly, injecting the loopback URL.
///
/// Shells out to `am start -n com.weylus.shell/.NativeStreamActivity -a android.intent.action.VIEW
/// --es url <url>`. The native MediaCodec client is the default (measured ~32% more presented fps
/// and a quarter of the WebView's latency); it reads `?capturable=` out of the URL the same way the
/// web client does. `.MainActivity` (WebView + address dialog) stays the LAN/manual fallback.
/// If the shell app is not installed, `am start` will print an `Error:` message, returning an `Err`.
pub fn open_app(serial: &str, url: &str) -> io::Result<()> {
    // Single-quote the URL: `adb shell` hands the command to the device shell, which
    // would otherwise split a multi-param URL (`?role=x&capturable=y`) at the `&`.
    let quoted = format!("'{url}'");
    let output = adb_command()
        .args([
            "-s",
            serial,
            "shell",
            "am",
            "start",
            "-n",
            "com.weylus.shell/.NativeStreamActivity",
            "-a",
            "android.intent.action.VIEW",
            "--es",
            "url",
            &quoted,
        ])
        .output()?;
    check_status(&output, "adb shell am start (shell app)")?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    if stdout.contains("Error:") {
        return Err(io::Error::new(
            io::ErrorKind::Other,
            format!("am start (shell app) failed for {url}: {}", stdout.trim()),
        ));
    }
    debug!("Launched Weylus Android shell with {url} on device {serial}.");
    Ok(())
}

/// Ensure the adb server daemon is running (`adb start-server`).
///
/// The `host:track-devices` watcher connects to the adb server socket directly
/// (127.0.0.1:5037); if no server is running there is nothing to connect to.
/// This is a no-op when a server is already up.
pub fn start_server() -> io::Result<()> {
    let output = adb_command().arg("start-server").output()?;
    check_status(&output, "adb start-server")
}

/// Whether `pkg` (e.g. `com.weylus.shell`) is installed on the device.
///
/// Uses `pm list packages <pkg>`, which prints `package:<pkg>` iff installed.
/// Used by the zero-touch flow to decide whether an `adb install` is needed (D13).
pub fn is_package_installed(serial: &str, pkg: &str) -> io::Result<bool> {
    let output = adb_command()
        .args(["-s", serial, "shell", "pm", "list", "packages", pkg])
        .output()?;
    check_status(&output, "adb shell pm list packages")?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    // `pm list packages` does substring matching, so confirm an exact line.
    Ok(stdout.lines().any(|l| l.trim() == format!("package:{pkg}")))
}

/// The device's physical panel size in landscape order (`width >= height`), from `wm size`.
pub fn panel_size(serial: &str) -> io::Result<(u32, u32)> {
    let output = adb_command()
        .args(["-s", serial, "shell", "wm", "size"])
        .output()?;
    check_status(&output, "adb shell wm size")?;
    parse_wm_size(&String::from_utf8_lossy(&output.stdout))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "unexpected `wm size` output"))
}

/// Parses `Physical size: 2120x3000` (ignoring any `Override size:` line) into landscape order.
fn parse_wm_size(stdout: &str) -> Option<(u32, u32)> {
    let size = stdout
        .lines()
        .find_map(|l| l.trim().strip_prefix("Physical size:"))?;
    let (a, b) = size.trim().split_once('x')?;
    let (a, b): (u32, u32) = (a.parse().ok()?, b.parse().ok()?);
    Some((a.max(b), a.min(b)))
}

/// Whether `pkg` owns the device's top resumed activity.
pub fn is_app_foreground(serial: &str, pkg: &str) -> io::Result<bool> {
    let output = adb_command()
        .args([
            "-s",
            serial,
            "shell",
            "dumpsys activity activities | grep -E 'topResumedActivity|mResumedActivity'",
        ])
        .output()?;
    // grep exits 1 when nothing is resumed (screen off), which is a valid "no".
    if !output.status.success() && !output.stderr.is_empty() {
        check_status(&output, "adb shell dumpsys activity")?;
    }
    Ok(top_activity_is(
        &String::from_utf8_lossy(&output.stdout),
        pkg,
    ))
}

fn top_activity_is(dumpsys: &str, pkg: &str) -> bool {
    dumpsys
        .lines()
        .next()
        .is_some_and(|line| line.contains(&format!(" {pkg}/")))
}

/// `versionCode` of `pkg` installed on the device, or `None` if it isn't installed.
///
/// Reads `dumpsys package <pkg>` and pulls the first `versionCode=NNN` token. The zero-touch
/// flow compares this against [`SHELL_VERSION_CODE`] to reinstall a stale shell after a host
/// upgrade (a plain "is it installed?" check never upgrades an out-of-date apk).
pub fn installed_version_code(serial: &str, pkg: &str) -> io::Result<Option<u32>> {
    let output = adb_command()
        .args(["-s", serial, "shell", "dumpsys", "package", pkg])
        .output()?;
    check_status(&output, "adb shell dumpsys package")?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    // dumpsys prints `versionCode=123 minSdk=...`; take the digits after the first occurrence.
    let code = stdout.split("versionCode=").nth(1).and_then(|rest| {
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        digits.parse::<u32>().ok()
    });
    Ok(code)
}

/// `versionCode` of the bundled `com.weylus.shell` APK. **Must be kept in lockstep with
/// `android/app/build.gradle.kts` `versionCode`** — the zero-touch flow reinstalls when the
/// device's installed code is lower than this, so bump both together when shipping a new shell.
pub const SHELL_VERSION_CODE: u32 = 5;

/// Install (or reinstall, `-r`) an APK onto the device (`adb install -r <apk>`).
///
/// The APK path is supplied by the caller — the Tauri installer bundles it (D13);
/// there is no APK embedded in this binary. Callers that have no APK path skip
/// this entirely.
pub fn install_apk(serial: &str, apk_path: &str) -> io::Result<()> {
    let output = adb_command()
        .args(["-s", serial, "install", "-r", apk_path])
        .output()?;
    check_status(&output, "adb install")?;
    // `adb install` can print "Failure [...]" to stdout while exiting 0.
    let stdout = String::from_utf8_lossy(&output.stdout);
    if stdout.contains("Failure") {
        // Don't prefix here — callers add "adb install failed:" context; the
        // stdout already carries the "Failure [INSTALL_FAILED_…]" detail.
        return Err(io::Error::new(
            io::ErrorKind::Other,
            stdout.trim().to_string(),
        ));
    }
    debug!("Installed {apk_path} on device {serial}.");
    Ok(())
}

/// Uninstall `package` (e.g. `com.weylus.shell`) from the device (`adb uninstall <package>`).
///
/// Returns a human-readable error string on failure. Like `adb install`, `adb uninstall`
/// can print "Failure [...]" to stdout while still exiting 0, so we surface that too.
pub fn uninstall_apk(serial: &str, package: &str) -> Result<(), String> {
    let output = adb_command()
        .args(["-s", serial, "uninstall", package])
        .output()
        .map_err(|e| format!("failed to run adb uninstall: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let msg = stderr.trim();
        return Err(if msg.is_empty() {
            format!("adb uninstall failed with {}", output.status)
        } else {
            format!("adb uninstall failed: {msg}")
        });
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    if stdout.contains("Failure") {
        return Err(format!("adb uninstall failed: {}", stdout.trim()));
    }
    debug!("Uninstalled {package} from device {serial}.");
    Ok(())
}

/// Turn a non-zero exit status into an `io::Error` carrying adb's stderr.
fn check_status(output: &Output, ctx: &str) -> io::Result<()> {
    if output.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let msg = stderr.trim();
        Err(io::Error::new(
            io::ErrorKind::Other,
            if msg.is_empty() {
                format!("{ctx} failed with {}", output.status)
            } else {
                format!("{ctx} failed: {msg}")
            },
        ))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn parses_the_physical_panel_size_in_landscape_order() {
        let out = "Physical size: 2120x3000
Override size: 1060x1500
";
        assert_eq!(super::parse_wm_size(out), Some((3000, 2120)));
        assert_eq!(
            super::parse_wm_size("Physical size: 2560x1600"),
            Some((2560, 1600))
        );
        assert_eq!(super::parse_wm_size("error: no devices"), None);
    }

    use super::*;

    /// The zero-touch upgrade (`watcher.rs`) reinstalls only when the device's installed
    /// versionCode is *lower* than [`SHELL_VERSION_CODE`]. If the gradle bump is forgotten,
    /// every already-paired tablet silently keeps the stale shell forever — which is exactly
    /// the "just hand them a new apk" chore the auto-install exists to remove. Pin the lockstep.
    #[test]
    fn shell_version_code_matches_gradle() {
        let gradle = include_str!("../../android/app/build.gradle.kts");
        let code: u32 = gradle
            .split("versionCode")
            .nth(1)
            .expect("no versionCode in build.gradle.kts")
            .trim_start_matches([' ', '='])
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect::<String>()
            .parse()
            .expect("versionCode is not a number");
        assert_eq!(
            code, SHELL_VERSION_CODE,
            "android/app/build.gradle.kts versionCode ({code}) and adb::SHELL_VERSION_CODE \
             ({SHELL_VERSION_CODE}) must be bumped together"
        );
    }

    #[test]
    fn top_activity_matches_the_exact_package() {
        let line = "  topResumedActivity=ActivityRecord{193 u0 com.weylus.shell/.NativeStreamActivity t9}\n";
        assert!(top_activity_is(line, "com.weylus.shell"));
        assert!(!top_activity_is(line, "com.weylus"));
        let other =
            "  topResumedActivity=ActivityRecord{160 u0 com.android.launcher/.Launcher t5}\n";
        assert!(!top_activity_is(other, "com.weylus.shell"));
        assert!(!top_activity_is("", "com.weylus.shell"));
    }

    #[test]
    fn parses_authorized_and_unauthorized_devices() {
        let stdout = "List of devices attached\n\
             ABC123XYZ        device product:sunfish model:Pixel_4a device:sunfish transport_id:1\n\
             99887766         unauthorized usb:1-1\n\
             \n";
        let devices = parse_devices(stdout);
        assert_eq!(devices.len(), 2);

        assert_eq!(devices[0].serial, "ABC123XYZ");
        assert_eq!(devices[0].state, "device");
        assert_eq!(devices[0].model.as_deref(), Some("Pixel 4a"));
        assert!(devices[0].is_ready());
        assert_eq!(devices[0].label(), "Pixel 4a (ABC123XYZ)");

        assert_eq!(devices[1].serial, "99887766");
        assert_eq!(devices[1].state, "unauthorized");
        assert!(devices[1].model.is_none());
        assert!(!devices[1].is_ready());
        assert_eq!(devices[1].label(), "99887766");
    }

    #[test]
    fn empty_output_yields_no_devices() {
        assert!(parse_devices("List of devices attached\n\n").is_empty());
        assert!(parse_devices("").is_empty());
    }
}
