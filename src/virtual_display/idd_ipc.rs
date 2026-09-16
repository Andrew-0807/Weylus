//! Windows virtual-display control via the **MTT VDD** Indirect Display Driver
//! (`VirtualDrivers/Virtual-Display-Driver`, by MikeTheTech — the driver shipped by
//! `winget install VirtualDrivers.Virtual-Display-Driver`). BUILD-SPEC D4, open question #6.
//!
//! ## Why this replaced the old protocol
//! The original `idd_ipc` targeted MolotovCherry's `virtual-display-rs`, which spoke JSON
//! (`{"Notify":…}` / `{"Remove":[1]}` + `0x4`) over `\\.\pipe\virtualdisplaydriver`. The
//! maintained fork that winget now installs is a **different driver** with a **different
//! wire protocol**, so that code could never reach it. This module drives the fork.
//!
//! ## Wire protocol (reverse-engineered from `MttVDD.dll` + `Python-VDD-Pipe-Control`, and
//! verified live 2026-08-15)
//! Named pipe `\\.\pipe\MTTVirtualDisplayPipe`. A command is a bare **UTF-16LE** string —
//! **no terminator byte, no length prefix**. The driver acts on it and (in practice) sends
//! no reply, so we do not wait for one. Relevant commands:
//! - `SETDISPLAYCOUNT <n>` — set the number of active virtual monitors. `n >= 1` plugs/keeps
//!   that many (verified 1↔2), and the driver persists the count into `vdd_settings.xml`.
//! - `RELOAD_DRIVER` — re-read `vdd_settings.xml` (GPU/resolutions). Does *not* plug/unplug.
//!
//! ## Config file
//! `C:\VirtualDisplayDriver\vdd_settings.xml` lists the advertised `<resolution>`s; the
//! `<global>` refresh-rate list (60/90/120/144/165/244) is replicated to every resolution.
//! The folder grants `Authenticated Users: Modify`, so a non-elevated Weylus can edit it.
//! To advertise a mode not already present we insert a `<resolution>` and `RELOAD_DRIVER`.
//!
//! ## Why enable/disable are *not* `SETDISPLAYCOUNT`
//! `SETDISPLAYCOUNT 0` is unreliable: the driver treats a count of 0 as *invalid* and either
//! no-ops (keeps one monitor) or drops the device into `CM_PROB_FAILED_POST_START` and destroys
//! the pipe (recoverable only by an elevated PnP device restart). So the pipe cannot turn the
//! monitor off, and uninstalling the driver is far too big a hammer.
//!
//! Instead [`disable`] **detaches the virtual display from the desktop** with
//! `ChangeDisplaySettingsExW` (a zeroed mode + `DM_POSITION|DM_PELSWIDTH|DM_PELSHEIGHT`) — the
//! same thing "Disconnect this display" does in Windows Settings. The driver stays installed and
//! the monitor stays plugged, but it owns no desktop area, so the cursor and windows cannot wander
//! onto it. `CDS_UPDATEREGISTRY` persists that across app exit *and* reboot, which is the point:
//! a detached display must not come back just because Weylus is closed. [`enable`] attaches it
//! again. Neither needs elevation.
//!
//! On non-Windows targets the whole module is compiled out (`#![cfg(target_os = "windows")]`).

#![cfg(target_os = "windows")]

use std::io::Write;
use std::os::windows::process::CommandExt;

use super::{VirtualDisplayConfig, VirtualDisplayResult};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone, PartialEq, Eq)]
struct PnpDeviceInfo {
    instance_id: String,
    #[allow(dead_code)]
    started: bool,
    disabled: bool,
}

/// Query the MTT VDD driver device instance ID and status via pnputil.
fn query_mtt_device() -> Result<Option<PnpDeviceInfo>, String> {
    let out = std::process::Command::new("pnputil")
        .args(["/enum-devices", "/deviceid", "Root\\MttVDD"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("failed to run pnputil: {e}"))?;

    let text = String::from_utf8_lossy(&out.stdout);
    let mut instance_id = None;
    let mut started = false;
    let mut disabled = false;

    for line in text.lines() {
        let line_u = line.to_ascii_uppercase();
        if let Some(idx) = line_u.find("ROOT\\") {
            if let Some(word) = line[idx..].split_whitespace().next() {
                instance_id = Some(word.to_string());
            }
        }
        let line_l = line.to_ascii_lowercase();
        if line_l.contains("status") {
            // pnputil reports a *disabled* root-enumerated device as "Disconnected", never
            // "Disabled" (only Get-PnpDevice exposes CM_PROB_DISABLED), so matching on "disable"
            // never fires and enable() would skip the /enable-device kick and fail on the pipe.
            // Anything that is not "Started" needs the kick; it is a no-op if already enabled.
            started = line_l.contains("started");
            disabled = !started;
        }
    }

    if let Some(id) = instance_id {
        Ok(Some(PnpDeviceInfo {
            instance_id: id,
            started,
            disabled,
        }))
    } else {
        Ok(None)
    }
}

/// Enable or disable the PnP device without uninstalling the driver files.
fn set_device_enabled(instance_id: &str, enable: bool) -> Result<(), String> {
    let flag = if enable {
        "/enable-device"
    } else {
        "/disable-device"
    };

    let out = std::process::Command::new("pnputil")
        .args([flag, instance_id])
        .creation_flags(CREATE_NO_WINDOW)
        .output();

    if let Ok(ref o) = out {
        if o.status.success() {
            std::thread::sleep(std::time::Duration::from_millis(300));
            return Ok(());
        }
    }

    // pnputil /enable-device refuses a root device that is disabled *and* not started with
    // ERROR_DEVICE_NOT_CONNECTED (1167) — exactly the state the driver lands in after a
    // /disable-device. Enable-PnpDevice drives the same device node through a different API and
    // succeeds there, so retry with the cmdlet before giving up (and once more elevated).
    let cmdlet = format!(
        "{}-PnpDevice -InstanceId '{instance_id}' -Confirm:$false -ErrorAction Stop",
        if enable { "Enable" } else { "Disable" }
    );
    let cmdlet_out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &cmdlet])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    if let Ok(ref o) = cmdlet_out {
        if o.status.success() {
            std::thread::sleep(std::time::Duration::from_millis(300));
            return Ok(());
        }
    }

    // Fall back to elevated execution via PowerShell Start-Process -Verb RunAs
    let dir = std::env::temp_dir();
    let stamp = std::process::id();
    let ps1 = dir.join(format!("weylus-pnp-{stamp}.ps1"));
    let script = format!("{cmdlet}\nexit $LASTEXITCODE\n");
    if std::fs::write(&ps1, script).is_err() {
        return Err("failed to stage elevation script".to_string());
    }

    let outer = format!(
        "$p = Start-Process powershell -ArgumentList '-NoProfile','-ExecutionPolicy','Bypass','-File','{ps1}' -Verb RunAs -WindowStyle Hidden -Wait -PassThru; exit $p.ExitCode",
        ps1 = ps1.display()
    );

    let elev_out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &outer])
        .creation_flags(CREATE_NO_WINDOW)
        .output();

    let _ = std::fs::remove_file(&ps1);

    match elev_out {
        Ok(o) if o.status.success() => {
            std::thread::sleep(std::time::Duration::from_millis(300));
            Ok(())
        }
        _ => Err(format!(
            "pnputil {flag} failed. Please ensure administrator privileges are granted."
        )),
    }
}

/// Wait for the named pipe to become available after enabling the device.
fn wait_for_pipe_ready(timeout: std::time::Duration) -> Result<(), String> {
    let start = std::time::Instant::now();
    loop {
        if std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(PIPE_PATH)
            .is_ok()
        {
            return Ok(());
        }
        if start.elapsed() >= timeout {
            return Err(
                "timeout waiting for MTT VDD pipe to become ready after enabling device"
                    .to_string(),
            );
        }
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
}

/// The named pipe exposed by the MTT VDD driver.
const PIPE_PATH: &str = r"\\.\pipe\MTTVirtualDisplayPipe";

/// Where the driver reads its advertised resolutions / monitor count from.
const SETTINGS_PATH: &str = r"C:\VirtualDisplayDriver\vdd_settings.xml";

/// Encode a command as the driver expects it on the wire: UTF-16LE bytes, no terminator.
fn encode_command(cmd: &str) -> Vec<u8> {
    cmd.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

/// Open the control pipe and write a single command frame.
///
/// Returns a [`VirtualDisplayResult::Error`] describing the failure — the same variant the
/// GUI/caller already handles (`mod.rs` maps a missing driver to `Error`), so behavior is
/// unchanged when the driver is absent.
fn send_pipe_command(cmd: &str) -> Result<(), VirtualDisplayResult> {
    let mut pipe = match std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(PIPE_PATH)
    {
        Ok(pipe) => pipe,
        Err(e) => {
            // ERROR_PIPE_BUSY == 231: driver installed but momentarily busy.
            if e.raw_os_error() == Some(231) {
                return Err(VirtualDisplayResult::Error(
                    "MTT VDD pipe is busy (ERROR_PIPE_BUSY); try again in a moment.".to_string(),
                ));
            }
            return Err(VirtualDisplayResult::Error(format!(
                "MTT VDD driver not reachable on {PIPE_PATH}: {e}. Install it \
                 (winget install VirtualDrivers.Virtual-Display-Driver) — see driver/README.md."
            )));
        }
    };

    let payload = encode_command(cmd);
    if let Err(e) = pipe.write_all(&payload) {
        return Err(VirtualDisplayResult::Error(format!(
            "failed to write to {PIPE_PATH}: {e}"
        )));
    }
    if let Err(e) = pipe.flush() {
        return Err(VirtualDisplayResult::Error(format!(
            "failed to flush {PIPE_PATH}: {e}"
        )));
    }
    Ok(())
}

/// Check if a specific <resolution> block with both width and height is already in the XML.
fn is_resolution_present(xml: &str, width: u32, height: u32) -> bool {
    let mut rest = xml;
    let w_needle = format!("<width>{}</width>", width);
    let h_needle = format!("<height>{}</height>", height);
    while let Some(start) = rest.find("<resolution>") {
        let block_start = &rest[start..];
        if let Some(end) = block_start.find("</resolution>") {
            let block = &block_start[..end];
            if block.contains(&w_needle) && block.contains(&h_needle) {
                return true;
            }
            rest = &block_start[end + "</resolution>".len()..];
        } else {
            break;
        }
    }
    false
}

/// Total modes (resolutions × global refresh rates) MttVDD will still create a monitor for.
/// Measured on driver build 2026-08: 14 resolutions × 6 refresh rates = 84 works, 15 × 6 = 90
/// makes the driver accept `SETDISPLAYCOUNT 1` and then silently create no monitor at all, which
/// looks exactly like a missing driver. Held below the measured ceiling because the driver also
/// rewrites this file itself, so our count is not the only one that lands in it. Tune here if a
/// driver update moves the ceiling.
const MAX_ADVERTISED_MODES: usize = 60;

/// How many `<resolution>` entries fit under [`MAX_ADVERTISED_MODES`] given this settings file's
/// `<g_refresh_rate>` list, which the driver replicates across every resolution.
fn max_resolutions(xml: &str) -> usize {
    let rates = xml.matches("<g_refresh_rate>").count().max(1);
    (MAX_ADVERTISED_MODES / rates).clamp(4, 32)
}

/// Keep only the first `max` `<resolution>` blocks. New modes are prepended, so the ones dropped
/// are the least recently requested. Without this the list grows on every new client resolution
/// until it crosses the driver's ceiling and the virtual display stops appearing.
fn trim_resolutions(xml: &str, max: usize) -> String {
    let mut out = String::with_capacity(xml.len());
    let mut rest = xml;
    let mut kept = 0usize;
    while let Some(start) = rest.find("<resolution>") {
        let Some(end) = rest[start..].find("</resolution>") else {
            break;
        };
        let end = start + end + "</resolution>".len();
        if kept < max {
            out.push_str(&rest[..end]);
            kept += 1;
        } else {
            // Drop the block and the whitespace that indented it.
            out.push_str(rest[..start].trim_end_matches([' ', '\t', '\r', '\n']));
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

/// Best-effort: make sure the requested `width×height` is advertised in `vdd_settings.xml`,
/// prepending it at the top of <resolutions> (and reloading the driver) if absent.
/// Placing it at the top of <resolutions> tells Windows that this is the primary / recommended
/// native resolution for the display.
///
/// Returns `true` if the driver was reloaded.
fn ensure_resolution(config: &VirtualDisplayConfig) -> bool {
    let xml = match std::fs::read_to_string(SETTINGS_PATH) {
        Ok(xml) => xml,
        Err(e) => {
            // The driver owns this file; if it's unreadable the requested mode is silently
            // dropped otherwise. Surface it so a missing/locked settings file is diagnosable.
            tracing::warn!(
                "MTT VDD settings file {SETTINGS_PATH} unreadable ({e}); \
                 cannot advertise {}×{} — the driver keeps its existing modes.",
                config.width,
                config.height
            );
            return false;
        }
    };
    if is_resolution_present(&xml, config.width, config.height) {
        return false;
    }
    let Some(open_idx) = xml.find("<resolutions>") else {
        return false;
    };
    let insert_pos = open_idx + "<resolutions>".len();
    let block = format!(
        "\n        <resolution>\n            <width>{}</width>\n            <height>{}</height>\n            <refresh_rate>{}</refresh_rate>\n        </resolution>",
        config.width, config.height, config.refresh_rate
    );
    let mut patched = String::with_capacity(xml.len() + block.len());
    patched.push_str(&xml[..insert_pos]);
    patched.push_str(&block);
    patched.push_str(&xml[insert_pos..]);
    let patched = trim_resolutions(&patched, max_resolutions(&patched));
    if std::fs::write(SETTINGS_PATH, patched).is_err() {
        return false;
    }
    let _ = send_pipe_command("RELOAD_DRIVER");
    // RELOAD_DRIVER is not enough on its own: the new mode does not reach the device's mode table
    // until the PnP device restarts, and until then every switch to it is rejected with
    // DISP_CHANGE_BADPARAM no matter how long we wait (verified against 10 s of retries).
    if let Ok(Some(dev)) = query_mtt_device() {
        if set_device_enabled(&dev.instance_id, false).is_ok() {
            let _ = set_device_enabled(&dev.instance_id, true);
            let _ = wait_for_pipe_ready(std::time::Duration::from_secs(5));
        }
    }
    true
}

/// Enable the Weylus virtual monitor: plug it if the driver has none, then attach it to the
/// desktop at the requested mode.
///
/// A no-op (no flash) when it is already attached — re-attaching or re-plugging forces a GPU mode
/// set that flashes every monitor black.
pub fn enable(config: &VirtualDisplayConfig) -> VirtualDisplayResult {
    // Ensure the MTT VDD PnP device is enabled. If currently disabled, re-enable it.
    match query_mtt_device() {
        Ok(Some(dev)) => {
            if dev.disabled {
                if let Err(e) = set_device_enabled(&dev.instance_id, true) {
                    return VirtualDisplayResult::Error(format!(
                        "failed to enable virtual display device: {e}"
                    ));
                }
                if let Err(e) = wait_for_pipe_ready(std::time::Duration::from_secs(5)) {
                    return VirtualDisplayResult::Error(e);
                }
            }
        }
        Ok(None) => {
            return VirtualDisplayResult::Error(
                "MTT VDD driver device not found. Install it (Settings -> Install driver) — see driver/README.md."
                    .to_string(),
            );
        }
        Err(e) => {
            tracing::warn!("Failed to query MTT VDD device status: {e}");
        }
    }

    let mut sources = virtual_display_sources();
    if sources.iter().any(|(_, attached)| *attached) {
        return VirtualDisplayResult::Success(format!(
            "Virtual display already active ({}×{}@{}).",
            config.width, config.height, config.refresh_rate
        ));
    }

    // No virtual display source at all: the driver has nothing plugged, so ask it for one.
    if sources.is_empty() {
        ensure_resolution(config);
        if let Err(err) = send_pipe_command("SETDISPLAYCOUNT 1") {
            return err;
        }
        // The pipe write returning does not mean the device has enumerated yet.
        sources = wait_for_virtual_display_sources();
        if sources.is_empty() {
            return VirtualDisplayResult::Error(
                "MTT VDD accepted SETDISPLAYCOUNT 1 but no virtual display appeared.".to_string(),
            );
        }
    }

    // Attach every detached virtual source to the right of the real desktop. Detached sources
    // report no position, so we place them ourselves rather than trusting a stale registry entry.
    let x = real_desktop_right_edge();
    for (device, _) in &sources {
        let rc = attach(
            device,
            config.width,
            config.height,
            config.refresh_rate,
            x,
            0,
        );
        if rc != 0 {
            return VirtualDisplayResult::Error(format!(
                "attaching the virtual display failed (ChangeDisplaySettingsEx rc={rc})"
            ));
        }
    }
    let rc = apply_display_changes();
    if rc != 0 {
        return VirtualDisplayResult::Error(format!(
            "applying the display topology change failed (rc={rc})"
        ));
    }
    // The active mode is now whatever we just attached with, not whatever set_active_mode last
    // applied — clear the dedup cache so a later client-driven mode change is not skipped.
    *last_mode().lock().unwrap() = None;
    VirtualDisplayResult::Success(format!(
        "Virtual display enabled ({}×{}@{}).",
        config.width, config.height, config.refresh_rate
    ))
}

/// Disable the Weylus virtual monitor by disabling the PnP device node,
/// so the driver monitor no longer exists in Windows without uninstalling the driver files.
pub fn disable() -> VirtualDisplayResult {
    // Forget the applied mode: after disabling the monitor's active mode is no longer whatever we
    // last set, so a later set_active_mode must not dedup itself away.
    *last_mode().lock().unwrap() = None;

    // Disable the PnP device so the monitor is completely removed from Windows (driver files remain installed)
    match query_mtt_device() {
        Ok(Some(dev)) => {
            if dev.disabled {
                return VirtualDisplayResult::Success(
                    "Virtual display is already off.".to_string(),
                );
            }
            if let Err(e) = set_device_enabled(&dev.instance_id, false) {
                return VirtualDisplayResult::Error(format!(
                    "failed to disable virtual display device: {e}"
                ));
            }
            VirtualDisplayResult::Success(
                "Virtual display disabled and device removed.".to_string(),
            )
        }
        Ok(None) => VirtualDisplayResult::Success("Virtual display is already off.".to_string()),
        Err(e) => VirtualDisplayResult::Error(format!("failed to query device status: {e}")),
    }
}

/// Whether a virtual display is currently active: device must not be disabled and must be
/// attached to the desktop.
pub fn is_enabled() -> bool {
    if let Ok(Some(dev)) = query_mtt_device() {
        if dev.disabled {
            return false;
        }
    }
    virtual_display_sources()
        .iter()
        .any(|(_, attached)| *attached)
}

// ── Desktop attach/detach ────────────────────────────────────────────────────
//
// All of this goes through GDI (`EnumDisplayDevicesW` / `ChangeDisplaySettingsExW`) rather than
// DXGI: DXGI only enumerates outputs that are *attached to the desktop*, which is exactly the
// state `disable()` leaves the virtual display in — it would become invisible to `enable()`.

/// GDI device name of every display source whose monitor is a virtual display, paired with
/// whether it is currently attached to the desktop.
fn virtual_display_sources() -> Vec<([u16; 32], bool)> {
    use winapi::um::wingdi::{DISPLAY_DEVICEW, DISPLAY_DEVICE_ATTACHED_TO_DESKTOP};
    use winapi::um::winuser::EnumDisplayDevicesW;
    let mut sources = Vec::new();
    for i in 0u32..64 {
        unsafe {
            let mut dd: DISPLAY_DEVICEW = std::mem::zeroed();
            dd.cb = std::mem::size_of::<DISPLAY_DEVICEW>() as u32;
            if EnumDisplayDevicesW(std::ptr::null(), i, &mut dd, 0) == 0 {
                break;
            }
            if super::cursor_barrier::is_virtual_monitor(&dd.DeviceName) {
                let attached = dd.StateFlags & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP != 0;
                sources.push((dd.DeviceName, attached));
            }
        }
    }
    sources
}

/// Poll for a freshly plugged virtual display to enumerate (PnP is asynchronous).
fn wait_for_virtual_display_sources() -> Vec<([u16; 32], bool)> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let sources = virtual_display_sources();
        if !sources.is_empty() || std::time::Instant::now() >= deadline {
            return sources;
        }
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
}

/// Right edge of the *real* desktop in physical pixels, so a re-attached virtual display lands
/// beside it instead of on top of it. Read via `EnumDisplaySettingsW`, which — unlike
/// `GetSystemMetrics` or DXGI desktop coordinates — is unaffected by the process's DPI awareness.
fn real_desktop_right_edge() -> i32 {
    use winapi::um::wingdi::{DEVMODEW, DISPLAY_DEVICEW, DISPLAY_DEVICE_ATTACHED_TO_DESKTOP};
    use winapi::um::winuser::{EnumDisplayDevicesW, EnumDisplaySettingsW, ENUM_CURRENT_SETTINGS};
    let mut right = 0i32;
    for i in 0u32..64 {
        unsafe {
            let mut dd: DISPLAY_DEVICEW = std::mem::zeroed();
            dd.cb = std::mem::size_of::<DISPLAY_DEVICEW>() as u32;
            if EnumDisplayDevicesW(std::ptr::null(), i, &mut dd, 0) == 0 {
                break;
            }
            if dd.StateFlags & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP == 0
                || super::cursor_barrier::is_virtual_monitor(&dd.DeviceName)
            {
                continue;
            }
            let mut dm: DEVMODEW = std::mem::zeroed();
            dm.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
            if EnumDisplaySettingsW(dd.DeviceName.as_ptr(), ENUM_CURRENT_SETTINGS, &mut dm) != 0 {
                right = right.max(dm.u1.s2().dmPosition.x + dm.dmPelsWidth as i32);
            }
        }
    }
    right
}

/// Stage a mode/position change for one display source. Staged only (`CDS_NORESET`) — nothing
/// happens until [`apply_display_changes`], so multi-source edits commit as one topology change.
fn stage_mode(device: &[u16; 32], dm: &mut winapi::um::wingdi::DEVMODEW) -> i32 {
    use winapi::um::wingdi::DM_SPECVERSION;
    use winapi::um::winuser::{ChangeDisplaySettingsExW, CDS_NORESET, CDS_UPDATEREGISTRY};
    dm.dmSize = std::mem::size_of::<winapi::um::wingdi::DEVMODEW>() as u16;
    dm.dmSpecVersion = DM_SPECVERSION as u16;
    dm.dmDeviceName.copy_from_slice(device);
    unsafe {
        ChangeDisplaySettingsExW(
            device.as_ptr(),
            dm,
            std::ptr::null_mut(),
            // UPDATEREGISTRY so the change survives app exit and reboot; NORESET to batch it.
            CDS_UPDATEREGISTRY | CDS_NORESET,
            std::ptr::null_mut(),
        )
    }
}

/// Attach a display source to the desktop at `width×height@refresh` with its top-left at `(x, y)`.
fn attach(device: &[u16; 32], width: u32, height: u32, refresh_rate: u32, x: i32, y: i32) -> i32 {
    use winapi::um::wingdi::{
        DEVMODEW, DM_BITSPERPEL, DM_DISPLAYFREQUENCY, DM_PELSHEIGHT, DM_PELSWIDTH, DM_POSITION,
    };
    let mut dm: DEVMODEW = unsafe { std::mem::zeroed() };
    dm.dmFields = DM_POSITION | DM_PELSWIDTH | DM_PELSHEIGHT | DM_BITSPERPEL | DM_DISPLAYFREQUENCY;
    dm.dmPelsWidth = width;
    dm.dmPelsHeight = height;
    dm.dmBitsPerPel = 32;
    dm.dmDisplayFrequency = refresh_rate;
    unsafe {
        dm.u1.s2_mut().dmPosition = winapi::shared::windef::POINTL { x, y };
    }
    stage_mode(device, &mut dm)
}

/// Commit every staged [`stage_mode`] change as a single desktop topology change.
fn apply_display_changes() -> i32 {
    use winapi::um::winuser::ChangeDisplaySettingsExW;
    unsafe {
        ChangeDisplaySettingsExW(
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
        )
    }
}

/// Set the **active mode** of the attached MTT VDD virtual monitor to `width×height@refresh`
/// (auto-resolution P2). `enable()` only *advertises + plugs* a mode; the live active mode is a
/// separate `ChangeDisplaySettingsExW` on the virtual display's GDI device, which we locate by
/// matching the monitor hardware id (see [`super::cursor_barrier::is_virtual_monitor`]).
///
/// Deduplicated: repeat calls with the same mode are a no-op (mode switches flicker the desktop),
/// so it is safe to call on every Config. Returns an error (not a panic) when no virtual display
/// is attached.
pub fn set_active_mode(width: u32, height: u32, refresh_rate: u32) -> VirtualDisplayResult {
    // Ensure even dimensions (required for NVENC / video codecs)
    let width = width - (width % 2);
    let height = height - (height % 2);
    if width == 0 || height == 0 {
        return VirtualDisplayResult::Error("invalid resolution 0x0".to_string());
    }

    if *last_mode().lock().unwrap() == Some((width, height, refresh_rate)) {
        return VirtualDisplayResult::Success("virtual display mode unchanged".to_string());
    }

    // The mode must be advertised before the switch will take (else DISP_CHANGE_BADMODE).
    let reloaded = ensure_resolution(&VirtualDisplayConfig {
        width,
        height,
        refresh_rate,
    });
    // Advertising a new mode restarts the PnP device, which takes the monitor off the desktop.
    // Plug it back in (and attach it at the requested mode) before touching its mode table.
    if reloaded {
        if let VirtualDisplayResult::Error(e) = enable(&VirtualDisplayConfig {
            width,
            height,
            refresh_rate,
        }) {
            return VirtualDisplayResult::Error(e);
        }
    }

    let ctx = crate::capturable::win_ctx::WinCtx::new();
    let Some(name) = ctx
        .get_outputs()
        .iter()
        .find(|o| super::cursor_barrier::is_virtual_monitor(&o.DeviceName))
        .map(|o| o.DeviceName)
    else {
        return VirtualDisplayResult::Error(
            "no MTT VDD virtual display attached; cannot set its mode".to_string(),
        );
    };

    let rc = unsafe { change_display_mode(&name, width, height, refresh_rate) };

    if rc == 0 {
        *last_mode().lock().unwrap() = Some((width, height, refresh_rate));
        tracing::info!("virtual display successfully set to {width}×{height}@{refresh_rate}");
        VirtualDisplayResult::Success(format!(
            "virtual display set to {width}×{height}@{refresh_rate}"
        ))
    } else {
        tracing::warn!(
            "ChangeDisplaySettingsEx failed (rc={rc}) for {width}×{height}@{refresh_rate}"
        );
        VirtualDisplayResult::Error(format!(
            "ChangeDisplaySettingsEx failed (rc={rc}) for {width}×{height}@{refresh_rate}"
        ))
    }
}

/// Last mode we applied, to skip redundant (flickery) switches. Process-wide: there is a single
/// virtual monitor.
fn last_mode() -> &'static std::sync::Mutex<Option<(u32, u32, u32)>> {
    static M: std::sync::OnceLock<std::sync::Mutex<Option<(u32, u32, u32)>>> =
        std::sync::OnceLock::new();
    M.get_or_init(|| std::sync::Mutex::new(None))
}

/// Raw `ChangeDisplaySettingsExW` for one GDI display device. Returns the `DISP_CHANGE_*` code
/// (0 = `DISP_CHANGE_SUCCESSFUL`). Physical pixels, so DPI scaling does not distort the request.
unsafe fn change_display_mode(
    device: &[u16; 32],
    width: u32,
    height: u32,
    refresh_rate: u32,
) -> i32 {
    use winapi::um::wingdi::{DEVMODEW, DM_DISPLAYFREQUENCY, DM_PELSHEIGHT, DM_PELSWIDTH};
    use winapi::um::winuser::{ChangeDisplaySettingsExW, CDS_UPDATEREGISTRY};
    let mut dm: DEVMODEW = std::mem::zeroed();
    dm.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
    dm.dmPelsWidth = width;
    dm.dmPelsHeight = height;
    dm.dmDisplayFrequency = refresh_rate;
    dm.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYFREQUENCY;
    ChangeDisplaySettingsExW(
        device.as_ptr(),
        &mut dm,
        std::ptr::null_mut(),
        CDS_UPDATEREGISTRY,
        std::ptr::null_mut(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The mode list must stay under the driver's ceiling; past it MttVDD creates no monitor.
    #[test]
    fn trims_the_oldest_resolutions() {
        let res = |w: u32| {
            format!("\n        <resolution>\n            <width>{w}</width>\n            <height>720</height>\n            <refresh_rate>60</refresh_rate>\n        </resolution>")
        };
        let xml = format!(
            "<vdd_settings>\n    <global>\n<g_refresh_rate>60</g_refresh_rate>\n</global>\n    <resolutions>{}{}{}\n    </resolutions>\n</vdd_settings>",
            res(1600),
            res(1920),
            res(2560)
        );
        let trimmed = trim_resolutions(&xml, 2);
        assert_eq!(trimmed.matches("<resolution>").count(), 2);
        assert!(trimmed.contains("<width>1600</width>"));
        assert!(trimmed.contains("<width>1920</width>"));
        // The least recently requested mode is the one that goes.
        assert!(!trimmed.contains("<width>2560</width>"));
        // Still well-formed enough for the driver to parse.
        assert!(trimmed.ends_with("\n    </resolutions>\n</vdd_settings>"));
        // A single global refresh rate leaves room for the clamp's maximum.
        assert_eq!(max_resolutions(&xml), 32);
        // The shipped driver default (6 global refresh rates) must stay under its ceiling.
        assert!(MAX_ADVERTISED_MODES / 6 < 15);
    }

    /// Commands go on the wire as UTF-16LE with no terminator (matches the driver /
    /// Python-VDD-Pipe-Control reference client).
    #[test]
    fn encodes_command_as_utf16le_no_terminator() {
        let bytes = encode_command("SETDISPLAYCOUNT 1");
        // 17 UTF-16 code units × 2 bytes, no trailing terminator.
        assert_eq!(bytes.len(), "SETDISPLAYCOUNT 1".len() * 2);
        assert_eq!(&bytes[0..2], &[b'S', 0]);
        assert_eq!(&bytes[2..4], &[b'E', 0]);
        assert_eq!(*bytes.last().unwrap(), 0); // high byte of ASCII '1'
        assert_eq!(bytes[bytes.len() - 2], b'1');
    }

    /// The reload command encodes to the exact documented bytes.
    #[test]
    fn reload_command_bytes() {
        assert_eq!(
            encode_command("RELOAD_DRIVER").len(),
            "RELOAD_DRIVER".len() * 2
        );
    }
}
