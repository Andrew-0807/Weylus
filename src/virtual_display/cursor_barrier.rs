//! Cursor barrier: keep the mouse (and therefore dragged windows) off the blank virtual
//! display while no device is streaming — WITHOUT unplugging the monitor. Unplugging would
//! change the display topology (a GPU mode set) and flash every monitor black; keeping the
//! monitor plugged and only gating *cursor reach* is flash-free.
//!
//! A single low-level mouse hook (`WH_MOUSE_LL`) clamps the cursor to the real monitors'
//! bounding rectangle whenever the barrier is armed. Connect/disconnect just flip `ALLOWED`;
//! the hook is installed once and lives for the process. A one-shot `ClipCursor` would not
//! do — Windows resets the clip on every foreground-window change — so this is event-driven
//! instead.
//!
//! ponytail: the barrier confines to the *bounding rect* of the real monitors, which assumes
//! they tile into a rectangle (side-by-side or stacked — the common case). An L-shaped layout
//! leaves a dead notch the cursor can still enter; switch to per-monitor region testing only
//! if that ever bites.

#![cfg(target_os = "windows")]

use std::mem::{size_of, zeroed};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, Once};

use winapi::ctypes::c_int;
use winapi::shared::minwindef::{LPARAM, LRESULT, WPARAM};
use winapi::shared::windef::{HHOOK, RECT};
use winapi::um::libloaderapi::GetModuleHandleW;
use winapi::um::wingdi::DISPLAY_DEVICEW;
use winapi::um::winuser::{
    CallNextHookEx, EnumDisplayDevicesW, GetMessageW, SetCursorPos, SetWindowsHookExW, HC_ACTION,
    MSG, MSLLHOOKSTRUCT, WH_MOUSE_LL,
};

use crate::capturable::win_ctx::WinCtx;

/// Rectangle the cursor is confined to while the barrier is armed; `None` = off (pass through).
static ALLOWED: Mutex<Option<RECT>> = Mutex::new(None);
static HOOK_STARTED: Once = Once::new();

/// Serializable snapshot of the barrier's state (see the shared contract in the task brief).
#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct BarrierStatus {
    /// `lock_out` was requested and a virtual monitor was found (bounds set).
    pub armed: bool,
    /// The low-level mouse hook is actually installed and confining.
    pub active: bool,
    /// Human-readable reason arming failed, if any.
    pub last_error: Option<String>,
}

/// `armed`: a virtual monitor was found on the last `lock_out`. `active`: the hook thread has
/// installed the hook. Both simple atomics — the last_error string lives behind its own Mutex.
static ARMED: AtomicBool = AtomicBool::new(false);
static ACTIVE: AtomicBool = AtomicBool::new(false);
static LAST_ERROR: Mutex<Option<String>> = Mutex::new(None);

/// Read the current barrier state (Windows accessor; `mod.rs` re-exports a cross-platform wrapper).
pub(super) fn status() -> BarrierStatus {
    // `active` = currently confining: armed AND the hook is installed. The hook
    // thread sets ACTIVE async, so right after arming this is briefly false
    // (armed && !active = "arming"); once released, armed is false so active is
    // false even though the persistent hook stays installed.
    BarrierStatus {
        armed: ARMED.load(Ordering::Relaxed),
        active: ARMED.load(Ordering::Relaxed) && ACTIVE.load(Ordering::Relaxed),
        last_error: LAST_ERROR.lock().unwrap().clone(),
    }
}

/// Arm the barrier: confine the cursor to the real monitors. No-op when no virtual display is
/// attached (there is nothing to lock the cursor out of).
pub fn lock_out() {
    let bounds = real_desktop_bounds();
    *ALLOWED.lock().unwrap() = bounds;
    match bounds {
        Some(r) => {
            ARMED.store(true, Ordering::Relaxed);
            *LAST_ERROR.lock().unwrap() = None;
            tracing::info!(
                "cursor barrier armed, confining to real desktop [{},{} {}x{}]",
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top
            );
            ensure_hook();
        }
        None => {
            ARMED.store(false, Ordering::Relaxed);
            let msg = "no virtual monitor detected; cursor barrier not armed".to_string();
            tracing::debug!("{msg}");
            *LAST_ERROR.lock().unwrap() = Some(msg);
        }
    }
}

/// Disarm the barrier: let the cursor move freely again (call when a device connects).
pub fn release() {
    *ALLOWED.lock().unwrap() = None;
    ARMED.store(false, Ordering::Relaxed);
    // Clear any stale arming error so status() doesn't report a past failure
    // while the barrier is intentionally off (e.g. a device is streaming).
    *LAST_ERROR.lock().unwrap() = None;
}

/// Bounding rectangle of every attached monitor that is NOT the MTT virtual display. Returns
/// `None` when no virtual display is present, so the barrier stays off in the ordinary case.
fn real_desktop_bounds() -> Option<RECT> {
    let ctx = WinCtx::new();
    let mut bounds: Option<RECT> = None;
    let mut saw_virtual = false;
    for o in ctx.get_outputs() {
        if is_virtual_monitor(&o.DeviceName) {
            saw_virtual = true;
            continue;
        }
        bounds = Some(union(bounds, o.DesktopCoordinates));
    }
    if saw_virtual {
        bounds
    } else {
        None
    }
}

/// True if the display source's monitor is a virtual display (e.g. MTT VDD, IddCx, Parsec).
/// `adapter_name` is a DXGI `\\.\DISPLAYx` name.
pub(super) fn is_virtual_monitor(adapter_name: &[u16; 32]) -> bool {
    unsafe {
        let mut dd: DISPLAY_DEVICEW = zeroed();
        dd.cb = size_of::<DISPLAY_DEVICEW>() as u32;
        // iDevNum 0 = the monitor attached to that display source (name is null-terminated).
        if EnumDisplayDevicesW(adapter_name.as_ptr(), 0, &mut dd, 0) == 0 {
            return false;
        }
        let id = String::from_utf16_lossy(&dd.DeviceID).to_ascii_uppercase();
        let str = String::from_utf16_lossy(&dd.DeviceString).to_ascii_uppercase();
        id.contains("MTT")
            || id.contains("VDD")
            || id.contains("VIRTUAL")
            || id.contains("IDDCX")
            || id.contains("PARSEC")
            || str.contains("MTT")
            || str.contains("VIRTUAL")
            || str.contains("IDDCX")
            || str.contains("VDD")
    }
}

/// Union of an optional running rect with another (pure; unit-tested).
fn union(a: Option<RECT>, b: RECT) -> RECT {
    match a {
        None => b,
        Some(a) => RECT {
            left: a.left.min(b.left),
            top: a.top.min(b.top),
            right: a.right.max(b.right),
            bottom: a.bottom.max(b.bottom),
        },
    }
}

/// Clamp a point into `r` (right/bottom are exclusive; pure; unit-tested).
fn clamp_to(x: i32, y: i32, r: &RECT) -> (i32, i32) {
    (
        x.max(r.left).min(r.right - 1),
        y.max(r.top).min(r.bottom - 1),
    )
}

unsafe extern "system" fn mouse_hook(code: c_int, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION {
        // Copy the rect out and drop the lock before SetCursorPos (which queues another event).
        let allowed = *ALLOWED.lock().unwrap();
        if let Some(rect) = allowed {
            let info = &*(lparam as *const MSLLHOOKSTRUCT);
            let (cx, cy) = clamp_to(info.pt.x, info.pt.y, &rect);
            if cx != info.pt.x || cy != info.pt.y {
                // Cursor is entering the phantom display: yank it back and swallow the move.
                SetCursorPos(cx, cy);
                return 1;
            }
        }
    }
    CallNextHookEx(ptr::null_mut(), code, wparam, lparam)
}

/// Install the low-level mouse hook once, on a dedicated message-pumping thread — `WH_MOUSE_LL`
/// requires the installing thread to run a message loop, so it must not be the caller's thread.
fn ensure_hook() {
    HOOK_STARTED.call_once(|| {
        std::thread::spawn(|| unsafe {
            let hook: HHOOK = SetWindowsHookExW(
                WH_MOUSE_LL,
                Some(mouse_hook),
                GetModuleHandleW(ptr::null()),
                0,
            );
            if hook.is_null() {
                ACTIVE.store(false, Ordering::Relaxed);
                let err = "SetWindowsHookExW failed (returned null); cursor barrier inactive";
                tracing::warn!("{err}");
                *LAST_ERROR.lock().unwrap() = Some(err.to_string());
                return;
            }
            ACTIVE.store(true, Ordering::Relaxed);
            let mut msg: MSG = zeroed();
            while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {}
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(l: i32, t: i32, r: i32, b: i32) -> RECT {
        RECT {
            left: l,
            top: t,
            right: r,
            bottom: b,
        }
    }

    #[test]
    fn union_grows_to_cover_both() {
        let u = union(Some(rect(0, 0, 1920, 1080)), rect(1920, 0, 3840, 1080));
        assert_eq!((u.left, u.top, u.right, u.bottom), (0, 0, 3840, 1080));
    }

    #[test]
    fn clamp_pulls_phantom_point_back_inside() {
        let real = rect(0, 0, 3840, 1080);
        // Cursor tries to cross right into the virtual display at x=4000 -> pulled to 3839.
        assert_eq!(clamp_to(4000, 500, &real), (3839, 500));
        // A point already inside is unchanged.
        assert_eq!(clamp_to(100, 100, &real), (100, 100));
    }
}
