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

    if !was_enabled {
        println!("restoring initial state (off)");
        ok(virtual_display::disable());
        settle();
    }
    println!("PASS — toggle detaches and re-attaches the virtual display");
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
