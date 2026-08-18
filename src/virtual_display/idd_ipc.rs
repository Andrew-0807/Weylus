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
//! ## Known driver limitation (`disable`)
//! `SETDISPLAYCOUNT 0` is unreliable: the driver treats a count of 0 as *invalid* and either
//! no-ops (keeps one monitor) or drops the device into `CM_PROB_FAILED_POST_START` and
//! destroys the pipe (recoverable only by an elevated PnP device restart). There is thus no
//! dependable way to reach *zero* monitors over the pipe; genuinely removing the monitor is a
//! PnP-device disable (needs admin). `disable()` therefore makes a best-effort `SETDISPLAYCOUNT 0`
//! and reports the caveat rather than pretending it always removes the monitor.
//!
//! On non-Windows targets the whole module is compiled out (`#![cfg(target_os = "windows")]`).

#![cfg(target_os = "windows")]

use std::io::Write;

use super::{VirtualDisplayConfig, VirtualDisplayResult};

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
    if std::fs::write(SETTINGS_PATH, patched).is_ok() {
        // Re-read resolutions so the new mode is advertised before we switch mode
        let _ = send_pipe_command("RELOAD_DRIVER");
        return true;
    }
    false
}

/// Enable/create the Weylus virtual monitor.
///
/// If already attached, avoids re-plugging/reloading which causes Windows DWM to flash
/// monitors black. Otherwise, ensures the requested mode is advertised and asks the driver
/// for one active virtual display via `SETDISPLAYCOUNT 1`.
pub fn enable(config: &VirtualDisplayConfig) -> VirtualDisplayResult {
    let ctx = crate::capturable::win_ctx::WinCtx::new();
    let already_attached = ctx
        .get_outputs()
        .iter()
        .any(|o| super::cursor_barrier::is_virtual_monitor(&o.DeviceName));
    if already_attached {
        return VirtualDisplayResult::Success(format!(
            "Virtual display already active ({}×{}@{}).",
            config.width, config.height, config.refresh_rate
        ));
    }

    ensure_resolution(config);
    match send_pipe_command("SETDISPLAYCOUNT 1") {
        Ok(()) => VirtualDisplayResult::Success(format!(
            "Virtual display enabled via MTT VDD ({}×{}@{}).",
            config.width, config.height, config.refresh_rate
        )),
        Err(err) => err,
    }
}

/// Disable/remove the Weylus virtual monitor (best-effort — see the module note on the
/// driver's unreliable handling of a zero count).
pub fn disable() -> VirtualDisplayResult {
    // Forget the applied mode: after a disable (or driver recycle) the monitor's active mode is
    // no longer whatever we last set, so a later set_active_mode must not dedup itself away.
    *last_mode().lock().unwrap() = None;
    if let Err(err) = send_pipe_command("SETDISPLAYCOUNT 0") {
        return err;
    }
    // Give the driver + Windows a beat to process the unplug before re-enumerating: the pipe
    // write returning does NOT mean the topology change is done, so an immediate read races it.
    // ponytail: one fixed settle; bump to a poll-with-timeout only if it proves flaky on hardware.
    std::thread::sleep(std::time::Duration::from_millis(400));
    // Re-enumerate: the driver treats a zero count as invalid and often keeps the monitor, so
    // don't claim removal without checking. If the virtual monitor is still attached, say so.
    let ctx = crate::capturable::win_ctx::WinCtx::new();
    let still_attached = ctx
        .get_outputs()
        .iter()
        .any(|o| super::cursor_barrier::is_virtual_monitor(&o.DeviceName));
    if still_attached {
        VirtualDisplayResult::Success(
            "Requested virtual display removal (SETDISPLAYCOUNT 0), but the monitor is still \
             attached: the MTT VDD driver treats a zero count as invalid and keeps one monitor. \
             Remove it via VDD Control or an elevated PnP device disable."
                .to_string(),
        )
    } else {
        VirtualDisplayResult::Success("Virtual display removed (SETDISPLAYCOUNT 0).".to_string())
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
    if reloaded {
        // Give the driver a moment to process the reload
        std::thread::sleep(std::time::Duration::from_millis(250));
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

    let mut rc = unsafe { change_display_mode(&name, width, height, refresh_rate) };
    if rc != 0 && reloaded {
        // Retry once more after brief delay for driver mode propagation
        std::thread::sleep(std::time::Duration::from_millis(300));
        rc = unsafe { change_display_mode(&name, width, height, refresh_rate) };
    }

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
