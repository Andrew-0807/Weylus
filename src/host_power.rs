//! Host standby detection (Windows): one hidden message-only window per process listens for
//! system suspend/resume and console display off/on, and keeps the result in an atomic that
//! every client's video thread polls to send `MessageOutbound::HostStandby`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Once;

use tracing::warn;
use winapi::shared::guiddef::{IsEqualGUID, GUID};
use winapi::shared::minwindef::{DWORD, LPARAM, LRESULT, UINT, WPARAM};
use winapi::shared::windef::HWND;
use winapi::um::winuser::{DefWindowProcW, WM_POWERBROADCAST};

static HOST_STANDBY: AtomicBool = AtomicBool::new(false);

const PBT_APMSUSPEND: WPARAM = 0x0004;
const PBT_APMRESUMESUSPEND: WPARAM = 0x0007;
const PBT_APMRESUMEAUTOMATIC: WPARAM = 0x0012;
const PBT_POWERSETTINGCHANGE: WPARAM = 0x8013;
const DEVICE_NOTIFY_WINDOW_HANDLE: DWORD = 0;
const CLASS_NAME: &str = "WeylusPowerWatcher\0";

/// GUID_CONSOLE_DISPLAY_STATE {6FE69556-704A-47A0-8F24-C28D936FDA47}: 0 off, 1 on, 2 dimmed.
const GUID_CONSOLE_DISPLAY_STATE: GUID = GUID {
    Data1: 0x6FE6_9556,
    Data2: 0x704A,
    Data3: 0x47A0,
    Data4: [0x8F, 0x24, 0xC2, 0x8D, 0x93, 0x6F, 0xDA, 0x47],
};

/// POWERBROADCAST_SETTING header; `data_length` bytes of payload follow it.
#[repr(C)]
struct PowerBroadcastSetting {
    power_setting: GUID,
    data_length: DWORD,
    data: [u8; 1],
}

#[link(name = "user32")]
extern "system" {
    fn RegisterPowerSettingNotification(
        recipient: HWND,
        setting: *const GUID,
        flags: DWORD,
    ) -> *mut winapi::ctypes::c_void;
    // A message-only window gets no broadcasts, so suspend/resume must be registered for.
    fn RegisterSuspendResumeNotification(
        recipient: HWND,
        flags: DWORD,
    ) -> *mut winapi::ctypes::c_void;
}

/// Starts the watcher on first call and returns whether the host is in standby
/// (suspending, or its displays are off).
pub fn host_standby_active() -> bool {
    static STARTED: Once = Once::new();
    STARTED.call_once(|| {
        std::thread::spawn(run_watcher);
    });
    HOST_STANDBY.load(Ordering::Relaxed)
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: UINT,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg != WM_POWERBROADCAST {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    match wparam {
        PBT_APMSUSPEND => HOST_STANDBY.store(true, Ordering::Relaxed),
        PBT_APMRESUMESUSPEND | PBT_APMRESUMEAUTOMATIC => {
            HOST_STANDBY.store(false, Ordering::Relaxed)
        }
        PBT_POWERSETTINGCHANGE if lparam != 0 => {
            let pbs = lparam as *const PowerBroadcastSetting;
            if IsEqualGUID(&(*pbs).power_setting, &GUID_CONSOLE_DISPLAY_STATE)
                && (*pbs).data_length >= 4
            {
                let state = std::ptr::read_unaligned((*pbs).data.as_ptr() as *const u32);
                HOST_STANDBY.store(state == 0, Ordering::Relaxed);
            }
        }
        _ => {}
    }
    1
}

fn run_watcher() {
    use std::ptr::null_mut;
    use winapi::um::libloaderapi::GetModuleHandleW;
    use winapi::um::winuser::{
        CreateWindowExW, DispatchMessageW, GetMessageW, RegisterClassW, TranslateMessage,
        HWND_MESSAGE, MSG, WNDCLASSW,
    };

    let class: Vec<u16> = CLASS_NAME.encode_utf16().collect();
    unsafe {
        let hinst = GetModuleHandleW(std::ptr::null());
        let mut wc: WNDCLASSW = std::mem::zeroed();
        wc.lpfnWndProc = Some(wnd_proc);
        wc.hInstance = hinst;
        wc.lpszClassName = class.as_ptr();
        RegisterClassW(&wc);
        let hwnd = CreateWindowExW(
            0,
            class.as_ptr(),
            class.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            null_mut(),
            hinst,
            null_mut(),
        );
        if hwnd.is_null() {
            warn!("Failed to create power watcher window; host standby detection disabled.");
            return;
        }
        if RegisterPowerSettingNotification(
            hwnd,
            &GUID_CONSOLE_DISPLAY_STATE,
            DEVICE_NOTIFY_WINDOW_HANDLE,
        )
        .is_null()
        {
            warn!("Display power notifications unavailable; display-off standby disabled.");
        }
        if RegisterSuspendResumeNotification(hwnd, DEVICE_NOTIFY_WINDOW_HANDLE).is_null() {
            warn!("Suspend notifications unavailable; sleep standby disabled.");
        }
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use winapi::um::winuser::{FindWindowExW, SendMessageW, HWND_MESSAGE};

    #[repr(C)]
    struct Setting {
        guid: GUID,
        len: u32,
        data: u32,
    }

    #[test]
    fn watcher_tracks_display_and_suspend_messages() {
        assert!(!host_standby_active());
        let class: Vec<u16> = CLASS_NAME.encode_utf16().collect();
        let mut hwnd = std::ptr::null_mut();
        for _ in 0..100 {
            hwnd = unsafe {
                FindWindowExW(
                    HWND_MESSAGE,
                    std::ptr::null_mut(),
                    class.as_ptr(),
                    std::ptr::null(),
                )
            };
            if !hwnd.is_null() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!hwnd.is_null(), "watcher window exists");
        let send = |w: WPARAM, s: Option<&Setting>| unsafe {
            SendMessageW(
                hwnd,
                WM_POWERBROADCAST,
                w,
                s.map_or(0, |s| s as *const Setting as LPARAM),
            );
            host_standby_active()
        };
        let display = |state: u32, len: u32| Setting {
            guid: GUID_CONSOLE_DISPLAY_STATE,
            len,
            data: state,
        };
        assert!(send(PBT_POWERSETTINGCHANGE, Some(&display(0, 4))), "off");
        assert!(
            !send(PBT_POWERSETTINGCHANGE, Some(&display(2, 4))),
            "dimmed"
        );
        assert!(send(PBT_POWERSETTINGCHANGE, Some(&display(0, 4))));
        assert!(!send(PBT_POWERSETTINGCHANGE, Some(&display(1, 4))), "on");
        assert!(!send(PBT_POWERSETTINGCHANGE, Some(&display(0, 0))), "short");
        let other = Setting {
            guid: GUID {
                Data1: 1,
                Data2: 2,
                Data3: 3,
                Data4: [0; 8],
            },
            len: 4,
            data: 0,
        };
        assert!(!send(PBT_POWERSETTINGCHANGE, Some(&other)), "other GUID");
        assert!(send(PBT_APMSUSPEND, None), "suspend");
        assert!(!send(PBT_APMRESUMEAUTOMATIC, None), "resume");
    }
}
