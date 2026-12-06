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

use winapi::shared::windef::RECT;

use super::{elevate, VirtualDisplayConfig, VirtualDisplayResult};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone, PartialEq, Eq)]
struct PnpDeviceInfo {
    instance_id: String,
    #[allow(dead_code)]
    started: bool,
    disabled: bool,
}

/// Parse `instance_id|ConfigManagerErrorCode` rows. Code 0 means started; any other code (22
/// disabled, 45 disconnected, ...) needs the enable kick, which is a no-op when already enabled.
/// A started node wins over a stopped one.
fn parse_device_rows(text: &str) -> Option<PnpDeviceInfo> {
    let mut best: Option<PnpDeviceInfo> = None;
    for line in text.lines() {
        let Some((id, code)) = line.trim().split_once('|') else {
            continue;
        };
        let Ok(code) = code.trim().parse::<u32>() else {
            continue;
        };
        let started = code == 0;
        if best.as_ref().is_none_or(|b| !b.started && started) {
            best = Some(PnpDeviceInfo {
                instance_id: id.trim().to_string(),
                started,
                disabled: !started,
            });
        }
    }
    best
}

/// Query the MTT VDD device node and its problem code. `Win32_PnPEntity.ConfigManagerErrorCode`
/// is numeric, so the result does not depend on the Windows display language.
fn query_mtt_device() -> Result<Option<PnpDeviceInfo>, String> {
    let script = r"Get-CimInstance Win32_PnPEntity | Where-Object { $_.HardwareID -contains 'Root\MttVDD' } | ForEach-Object { $_.PNPDeviceID + '|' + $_.ConfigManagerErrorCode }";
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("failed to run powershell: {e}"))?;
    Ok(parse_device_rows(&String::from_utf8_lossy(&out.stdout)))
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
        "{}-PnpDevice -InstanceId {} -Confirm:$false -ErrorAction Stop",
        if enable { "Enable" } else { "Disable" },
        elevate::ps_quote(instance_id)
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

    // Fall back to elevated execution through the verified bootstrap.
    match elevate::run(&format!("{cmdlet}\n$script:code = 0\n")) {
        Ok(r) if r.code == Some(0) => {
            std::thread::sleep(std::time::Duration::from_millis(300));
            Ok(())
        }
        _ => Err(format!(
            "pnputil {flag} failed. Please ensure administrator privileges are granted."
        )),
    }
}

/// Restarts the device node with at most one UAC prompt.
fn restart_device(instance_id: &str) -> Result<(), String> {
    let restarted = std::process::Command::new("pnputil")
        .args(["/restart-device", instance_id])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .is_ok_and(|o| o.status.success());
    if !restarted {
        let id = elevate::ps_quote(instance_id);
        let body = format!(
            "Disable-PnpDevice -InstanceId {id} -Confirm:$false -ErrorAction Stop\n\
             Enable-PnpDevice -InstanceId {id} -Confirm:$false -ErrorAction Stop\n\
             $script:code = 0\n"
        );
        match elevate::run(&body) {
            Ok(r) if r.code == Some(0) => {}
            Ok(r) => return Err(format!("elevated restart failed: {}", r.output.trim())),
            Err(e) => return Err(e),
        }
    }
    std::thread::sleep(std::time::Duration::from_millis(300));
    Ok(())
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

/// Every `<tag>N</tag>` integer in `s`.
fn tag_u32s(s: &str, tag: &str) -> Vec<u32> {
    let (open, close) = (format!("<{tag}>"), format!("</{tag}>"));
    let mut out = Vec::new();
    let mut rest = s;
    while let Some(i) = rest.find(&open) {
        let after = &rest[i + open.len()..];
        let Some(j) = after.find(&close) else { break };
        out.extend(after[..j].trim().parse::<u32>());
        rest = &after[j + close.len()..];
    }
    out
}

/// Refresh rates the driver advertises for `width×height`: the global list (replicated to every
/// listed resolution) plus the rate of each `<resolution>` block for that size. Empty when the
/// size has no block, because the global list applies only to listed resolutions.
fn advertised_rates(xml: &str, width: u32, height: u32) -> Vec<u32> {
    let mut rates = tag_u32s(xml, "g_refresh_rate");
    let globals = rates.len();
    let w_needle = format!("<width>{width}</width>");
    let h_needle = format!("<height>{height}</height>");
    let mut rest = xml;
    while let Some(start) = rest.find("<resolution>") {
        let block_start = &rest[start..];
        let Some(end) = block_start.find("</resolution>") else {
            break;
        };
        let block = &block_start[..end];
        if block.contains(&w_needle) && block.contains(&h_needle) {
            rates.extend(tag_u32s(block, "refresh_rate"));
        }
        rest = &block_start[end + "</resolution>".len()..];
    }
    if rates.len() == globals {
        rates.clear();
    }
    rates
}

/// [`advertised_rates`] read from the settings file; empty when it is unreadable.
fn advertised_rates_on_disk(width: u32, height: u32) -> Vec<u32> {
    std::fs::read_to_string(SETTINGS_PATH)
        .map(|xml| advertised_rates(&xml, width, height))
        .unwrap_or_default()
}

/// The requested rate if advertised, else the nearest advertised one (the lower on a tie). An
/// empty list means the advertised rates are unknown, so the request stands.
fn choose_rate(advertised: &[u32], requested: u32) -> u32 {
    if advertised.contains(&requested) {
        return requested;
    }
    advertised
        .iter()
        .copied()
        .min_by_key(|r| (r.abs_diff(requested), *r))
        .unwrap_or(requested)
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

/// Best-effort: make sure the requested `width×height@refresh_rate` is advertised in `vdd_settings.xml`,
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
    if advertised_rates(&xml, config.width, config.height).contains(&config.refresh_rate) {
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
        match restart_device(&dev.instance_id) {
            Ok(()) => {
                let _ = wait_for_pipe_ready(std::time::Duration::from_secs(5));
            }
            Err(e) => tracing::warn!("virtual display restart failed: {e}"),
        }
    }
    true
}

/// Enable the Weylus virtual monitor: plug it if the driver has none, then attach it to the
/// desktop at the requested mode.
///
/// A no-op (no flash) when it is already attached — re-attaching or re-plugging forces a GPU mode
/// set that flashes every monitor black. Needs no elevation while the device exists; only a device
/// that is disabled in PnP (or missing) goes through the elevated path.
pub fn enable(config: &VirtualDisplayConfig) -> VirtualDisplayResult {
    let mut sources = virtual_display_sources();
    if any_attached(&sources) {
        return VirtualDisplayResult::Success(format!(
            "Virtual display already active ({}×{}@{}).",
            config.width, config.height, config.refresh_rate
        ));
    }

    // No virtual display source at all: either the PnP device is disabled or the driver has
    // nothing plugged.
    if sources.is_empty() {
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

    // Detached sources report no position, so place them where the user last had the display,
    // else to the right of the real desktop. The saved spot is primary-relative: the primary
    // monitor's top-left is always the desktop origin.
    let (x, y) = load_position()
        .map(|saved| restore_origin(&saved, config.width, config.height))
        .unwrap_or((real_desktop_right_edge(), 0));
    for (device, _) in &sources {
        let rc = attach(
            device,
            config.width,
            config.height,
            config.refresh_rate,
            x,
            y,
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

/// Disable the Weylus virtual monitor by detaching it from the desktop (`ChangeDisplaySettingsExW`,
/// no elevation). The device stays installed and plugged, so [`enable`] can re-attach it.
pub fn disable() -> VirtualDisplayResult {
    // Forget the applied mode: after detaching, the active mode is no longer whatever we last set,
    // so a later set_active_mode must not dedup itself away.
    *last_mode().lock().unwrap() = None;

    let attached: Vec<_> = virtual_display_sources()
        .into_iter()
        .filter(|(_, attached)| *attached)
        .collect();
    if attached.is_empty() {
        return VirtualDisplayResult::Success("Virtual display is already off.".to_string());
    }
    // Read before detaching: a detached source reports no position.
    let former: Vec<RECT> = attached
        .iter()
        .filter_map(|(d, _)| source_rect(d))
        .collect();
    if let Some(r) = former.first() {
        save_position(r);
    }
    for (device, _) in &attached {
        let rc = detach(device);
        if rc != 0 {
            return VirtualDisplayResult::Error(format!(
                "detaching the virtual display failed (ChangeDisplaySettingsEx rc={rc})"
            ));
        }
    }
    let rc = apply_display_changes();
    if rc != 0 {
        return VirtualDisplayResult::Error(format!(
            "applying the display topology change failed (rc={rc})"
        ));
    }
    rescue_windows(former);
    VirtualDisplayResult::Success("Virtual display disabled.".to_string())
}

/// Desktop rectangle of an attached display source, in physical pixels.
fn source_rect(device: &[u16; 32]) -> Option<RECT> {
    use winapi::um::wingdi::DEVMODEW;
    use winapi::um::winuser::{EnumDisplaySettingsW, ENUM_CURRENT_SETTINGS};
    unsafe {
        let mut dm: DEVMODEW = std::mem::zeroed();
        dm.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
        if EnumDisplaySettingsW(device.as_ptr(), ENUM_CURRENT_SETTINGS, &mut dm) == 0 {
            return None;
        }
        let p = dm.u1.s2().dmPosition;
        Some(RECT {
            left: p.x,
            top: p.y,
            right: p.x + dm.dmPelsWidth as i32,
            bottom: p.y + dm.dmPelsHeight as i32,
        })
    }
}

/// `<config>/weylus/virtual_display_position.json`: the display's last desktop rectangle as
/// `[left, top, right, bottom]`, so [`enable`] can put it back where the user arranged it.
fn position_path() -> Option<std::path::PathBuf> {
    let mut p = dirs::config_dir()?;
    p.push("weylus");
    p.push("virtual_display_position.json");
    Some(p)
}

/// Save the attached virtual display's rectangle. Best effort: a failure only loses the spot.
fn save_position(r: &RECT) {
    let Some(path) = position_path() else { return };
    let json = serde_json::json!([r.left, r.top, r.right, r.bottom]).to_string();
    let res = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|_| std::fs::write(&path, json));
    if let Err(e) = res {
        tracing::warn!("failed to save virtual display position: {e}");
    }
}

fn load_position() -> Option<RECT> {
    let text = std::fs::read_to_string(position_path()?).ok()?;
    let [left, top, right, bottom]: [i32; 4] = serde_json::from_str(&text).ok()?;
    Some(RECT {
        left,
        top,
        right,
        bottom,
    })
}

/// Top-left for a `width×height` display going back to the `saved` spot. A display that sat left
/// of or above the primary keeps its right or bottom edge, so it still touches the primary when
/// its mode has changed size.
fn restore_origin(saved: &RECT, width: u32, height: u32) -> (i32, i32) {
    let x = if saved.right <= 0 {
        saved.right - width as i32
    } else {
        saved.left
    };
    let y = if saved.bottom <= 0 {
        saved.bottom - height as i32
    } else {
        saved.top
    };
    (x, y)
}

/// Move windows stranded in the detached display's former area onto the primary monitor. Windows
/// does not do this for a detached (still plugged) IddCx monitor, and apps such as Edge restore
/// their saved position on the display change, so several passes catch the late moves.
fn rescue_windows(former: Vec<RECT>) {
    if former.is_empty() {
        return;
    }
    std::thread::spawn(move || {
        for delay_ms in [0u64, 300, 1000, 2500] {
            std::thread::sleep(std::time::Duration::from_millis(delay_ms));
            unsafe {
                winapi::um::winuser::EnumWindows(
                    Some(rescue_window),
                    &former as *const Vec<RECT> as isize,
                );
            }
        }
    });
}

unsafe extern "system" fn rescue_window(hwnd: winapi::shared::windef::HWND, lparam: isize) -> i32 {
    use winapi::shared::windef::POINT;
    use winapi::um::winuser::*;
    let former = &*(lparam as *const Vec<RECT>);
    if IsWindowVisible(hwnd) == 0
        || IsIconic(hwnd) != 0
        || !MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL).is_null()
    {
        return 1;
    }
    let mut win: RECT = std::mem::zeroed();
    let mut mi: MONITORINFO = std::mem::zeroed();
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    let primary = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
    if GetWindowRect(hwnd, &mut win) == 0 || GetMonitorInfoW(primary, &mut mi) == 0 {
        return 1;
    }
    // shortcut: a maximized window is moved and resized, not re-maximized; use
    // SetWindowPlacement if one ends up with a stale maximized state.
    if let Some((x, y, w, h)) = rescue_rect(&win, former, &mi.rcWork) {
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            x,
            y,
            w,
            h,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
    1
}

/// Where a window overlapping one of the `former` display areas lands in `work`: same offset from
/// the top-left corner, shrunk and clamped to fit. `None` for windows that never were there.
fn rescue_rect(win: &RECT, former: &[RECT], work: &RECT) -> Option<(i32, i32, i32, i32)> {
    let from = former.iter().find(|f| {
        win.left < f.right && win.right > f.left && win.top < f.bottom && win.bottom > f.top
    })?;
    let w = (win.right - win.left).min(work.right - work.left);
    let h = (win.bottom - win.top).min(work.bottom - work.top);
    let x = (work.left + win.left - from.left).clamp(work.left, work.right - w);
    let y = (work.top + win.top - from.top).clamp(work.top, work.bottom - h);
    Some((x, y, w, h))
}

/// Whether a virtual display is currently attached to the desktop. A PnP-disabled device has no
/// display source, so it reads as off.
pub fn is_enabled() -> bool {
    any_attached(&virtual_display_sources())
}

/// Whether any virtual display source is attached to the desktop.
fn any_attached(sources: &[([u16; 32], bool)]) -> bool {
    sources.iter().any(|(_, attached)| *attached)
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

/// Detach a display source from the desktop: a zeroed width and height removes it from the
/// topology, the same as "Disconnect this display" in Windows Settings.
fn detach(device: &[u16; 32]) -> i32 {
    use winapi::um::wingdi::{DEVMODEW, DM_PELSHEIGHT, DM_PELSWIDTH, DM_POSITION};
    let mut dm: DEVMODEW = unsafe { std::mem::zeroed() };
    dm.dmFields = DM_POSITION | DM_PELSWIDTH | DM_PELSHEIGHT;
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

    // A display the user turned off stays off: advertising a mode restarts the device, which would
    // re-enable it (and can raise a UAC prompt).
    if !any_attached(&virtual_display_sources()) {
        return VirtualDisplayResult::Success(
            "virtual display is off; mode not applied".to_string(),
        );
    }

    // Advertising a mode can restart the device and re-attach it through `enable`, which reads
    // the saved spot, so record where the user has the display first.
    if let Some(r) = virtual_display_sources()
        .iter()
        .find(|(_, attached)| *attached)
        .and_then(|(d, _)| source_rect(d))
    {
        save_position(&r);
    }
    // The mode must be advertised before the switch will take (else DISP_CHANGE_BADMODE).
    let reloaded = ensure_resolution(&VirtualDisplayConfig {
        width,
        height,
        refresh_rate,
    });
    // Panels can ask for a rate the driver does not list; fall back to the nearest one it does.
    let requested_rate = refresh_rate;
    let refresh_rate = choose_rate(&advertised_rates_on_disk(width, height), refresh_rate);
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
        *last_mode().lock().unwrap() = Some((width, height, requested_rate));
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

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }

    /// A window stranded on the detached display keeps its offset and fits the primary work area.
    #[test]
    fn rescue_moves_only_windows_from_the_former_display() {
        let former = [rect(2560, 0, 4480, 1080)];
        let work = rect(0, 0, 2560, 1400);
        let moved = rescue_rect(&rect(2660, 100, 3460, 700), &former, &work);
        assert_eq!(moved, Some((100, 100, 800, 600)));
        // Larger than the work area: shrunk and pinned to its corner.
        let big = rescue_rect(&rect(2500, -10, 5600, 2000), &former, &work);
        assert_eq!(big, Some((0, 0, 2560, 1400)));
        // Off-screen elsewhere (a parked helper window): left alone.
        assert_eq!(
            rescue_rect(&rect(-5000, 0, -4000, 500), &former, &work),
            None
        );
    }

    /// Right or below the primary keeps the top-left; left or above keeps the touching edge.
    #[test]
    fn restores_the_saved_spot_for_any_size() {
        assert_eq!(
            restore_origin(&rect(2560, 300, 4480, 1380), 2560, 1600),
            (2560, 300)
        );
        assert_eq!(
            restore_origin(&rect(-1920, 0, 0, 1080), 2560, 1600),
            (-2560, 0)
        );
        assert_eq!(
            restore_origin(&rect(100, -1080, 2020, 0), 1920, 1200),
            (100, -1200)
        );
    }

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

    #[test]
    fn mode_gate_needs_an_attached_source() {
        let d = [0u16; 32];
        assert!(!any_attached(&[]));
        assert!(!any_attached(&[(d, false)]));
        assert!(any_attached(&[(d, false), (d, true)]));
    }

    #[test]
    fn rate_choice_prefers_exact_then_nearest() {
        let xml = "<g_refresh_rate>60</g_refresh_rate><g_refresh_rate>120</g_refresh_rate>\
            <resolution><width>1920</width><height>1080</height><refresh_rate>180</refresh_rate></resolution>\
            <resolution><width>800</width><height>600</height><refresh_rate>30</refresh_rate></resolution>";
        let rates = advertised_rates(xml, 1920, 1080);
        assert_eq!(rates, vec![60, 120, 180]);
        assert!(advertised_rates(xml, 2040, 1440).is_empty());
        assert_eq!(choose_rate(&rates, 180), 180);
        assert_eq!(choose_rate(&rates, 240), 180);
        assert_eq!(choose_rate(&rates, 90), 60); // tie goes to the lower rate
        assert_eq!(choose_rate(&[], 90), 90);
    }

    #[test]
    fn device_rows_parse_without_locale_text() {
        assert_eq!(parse_device_rows(""), None);
        assert_eq!(parse_device_rows("garbage\nROOT\\DISPLAY\\0000|x"), None);
        let d = parse_device_rows("ROOT\\DISPLAY\\0000|22\r\n").unwrap();
        assert!(d.disabled && !d.started);
        let d = parse_device_rows("ROOT\\DISPLAY\\0000|22\nROOT\\DISPLAY\\0001|0\n").unwrap();
        assert_eq!(d.instance_id, "ROOT\\DISPLAY\\0001");
        assert!(d.started && !d.disabled);
    }
}
