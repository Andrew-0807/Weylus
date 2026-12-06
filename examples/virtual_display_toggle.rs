//! Smoke test for the virtual-display enable/disable toggle (Windows only).
//!
//! Asserts the round trip that the settings toggle drives: `disable()` detaches the virtual
//! monitor from the desktop (so the cursor can no longer reach it) and `enable()` attaches it
//! again — with the driver left installed throughout. Restores whatever state it started in.
//!
//! Briefly changes the desktop topology, so every monitor flashes. Run:
//!   cargo run --release --example virtual_display_toggle

#[cfg(target_os = "windows")]
fn main() {
    use std::{thread::sleep, time::Duration};
    use weylus::virtual_display::{self, VirtualDisplayConfig, VirtualDisplayResult};

    // Windows applies a topology change asynchronously; re-reading immediately races it.
    let settle = || sleep(Duration::from_millis(700));

    let ok = |r: VirtualDisplayResult| match r {
        VirtualDisplayResult::Success(m) => println!("  ok: {m}"),
        other => panic!("  FAIL: {other:?}"),
    };

    let was_enabled = virtual_display::is_enabled();
    println!("virtual display initially {}", on_off(was_enabled));
    if virtual_display::detect().displays.is_empty() {
        panic!("no displays enumerated at all — cannot run");
    }

    println!("disable()");
    ok(virtual_display::disable());
    settle();
    assert!(
        !virtual_display::is_enabled(),
        "disable() returned Success but the virtual display is still attached to the desktop"
    );
    // The whole point: no desktop area means no place for the cursor to get lost in.
    let after_disable = virtual_display::detect().displays.len();

    println!("enable()");
    ok(virtual_display::enable(&VirtualDisplayConfig::default()));
    settle();
    assert!(
        virtual_display::is_enabled(),
        "enable() returned Success but no virtual display is attached to the desktop"
    );
    let after_enable = virtual_display::detect().displays.len();
    assert!(
        after_enable > after_disable,
        "enable() did not add a display back ({after_disable} -> {after_enable})"
    );

    // enable() is idempotent and must not flash the desktop a second time.
    ok(virtual_display::enable(&VirtualDisplayConfig::default()));

    // A window left on the virtual display must land on a real monitor once it is turned off.
    weylus::capturable::captrs_capture::enable_dpi_awareness();
    let probe = probe_window_on_virtual_display();
    println!("disable() with a window on the virtual display");
    ok(virtual_display::disable());
    sleep(Duration::from_secs(3));
    let on_screen = unsafe {
        !winapi::um::winuser::MonitorFromWindow(probe as _, 0 /* DEFAULTTONULL */).is_null()
    };
    assert!(on_screen, "the window stayed off-screen after disable()");

    if was_enabled {
        println!("restoring initial state (on)");
        ok(virtual_display::enable(&VirtualDisplayConfig::default()));
    }
    println!("PASS — toggle detaches and re-attaches the virtual display");
}

/// Open a window on the virtual display (which `enable()` places right of the real desktop) on a
/// thread that pumps its messages, so other threads can move it. Returns the HWND as an integer.
#[cfg(target_os = "windows")]
fn probe_window_on_virtual_display() -> usize {
    use winapi::um::winuser::*;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || unsafe {
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        let x = GetSystemMetrics(SM_CXVIRTUALSCREEN) + GetSystemMetrics(SM_XVIRTUALSCREEN) - 700;
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW, // tiling window managers leave tool windows where they are
            class.as_ptr(),
            class.as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            x,
            100,
            600,
            400,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
        SetWindowPos(hwnd, std::ptr::null_mut(), x, 100, 600, 400, SWP_NOZORDER);
        tx.send(hwnd as usize).unwrap();
        let mut msg = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            DispatchMessageW(&msg);
        }
    });
    let hwnd = rx.recv().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(300));
    let monitor = unsafe { MonitorFromWindow(hwnd as _, MONITOR_DEFAULTTONULL) };
    let primary = unsafe {
        MonitorFromPoint(
            winapi::shared::windef::POINT { x: 0, y: 0 },
            MONITOR_DEFAULTTOPRIMARY,
        )
    };
    assert!(
        !monitor.is_null() && monitor != primary,
        "probe window did not open on the virtual display (a tiling window manager may have moved it)"
    );
    hwnd
}

#[cfg(target_os = "windows")]
fn on_off(b: bool) -> &'static str {
    if b {
        "on"
    } else {
        "off"
    }
}

#[cfg(not(target_os = "windows"))]
fn main() {
    println!("virtual_display_toggle is Windows-only; nothing to do.");
}
