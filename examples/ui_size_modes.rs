//! Drives the three "Desktop Size" outcomes for an 11" 3200×1440 tablet straight at the virtual
//! display, so the host half of the feature can be verified without the tablet in hand:
//! Auto → 3200×1440, Larger UI → 2128×960, Largest UI → 1600×720.
//!
//! Asserts each mode actually lands on the desktop (EnumDisplaySettings, not the request we sent)
//! and that `vdd_settings.xml` picked up no fractional junk. Flashes the monitors. Run:
//!   cargo run --release --example ui_size_modes

#[cfg(target_os = "windows")]
fn main() {
    use std::{thread::sleep, time::Duration};
    use weylus::virtual_display::{self, VirtualDisplayConfig, VirtualDisplayResult};

    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .init();

    // Same call main.rs makes. Without it DXGI DesktopCoordinates come back DPI-scaled, so a
    // 3200×1440 virtual display reads as 1600×720 and every assertion below fails on a lie.
    weylus::capturable::captrs_capture::enable_dpi_awareness();

    // Windows applies a mode change asynchronously; re-reading immediately races it.
    let settle = || sleep(Duration::from_millis(1200));

    let ok = |r: VirtualDisplayResult| match r {
        VirtualDisplayResult::Success(m) => println!("  ok: {m}"),
        other => panic!("  FAIL: {other:?}"),
    };

    let was_enabled = virtual_display::is_enabled();
    if !was_enabled {
        println!("enabling virtual display");
        ok(virtual_display::enable(&VirtualDisplayConfig::default()));
        settle();
    }

    // The driver's mode list predates `snap_mode()` and still holds fractional junk (1500×1038,
    // 2700×1518, …), so only the entries this run adds are under test.
    let settings = r"C:\VirtualDisplayDriver\vdd_settings.xml";
    let before = mode_lines(settings);

    // What ts/lib.ts `readable_mode()` produces on the 3.2K tablet at ui_scale 1 / 1.5 / 2.
    for (label, w, h) in [
        ("Auto", 3200u32, 1440u32),
        ("Larger UI", 2133, 960),
        ("Largest UI", 1600, 720),
        ("fresh mode", 2200, 992),
    ] {
        let (sw, sh) = virtual_display::snap_mode(w, h);
        println!("{label}: request {w}×{h} -> snapped {sw}×{sh}");
        ok(virtual_display::set_mode(w, h, 60));
        settle();
        let displays = virtual_display::detect().displays;
        assert!(
            displays.iter().any(|d| d.width == sw && d.height == sh),
            "{label}: no display came back at {sw}×{sh}; got {}",
            displays
                .iter()
                .map(|d| d.describe())
                .collect::<Vec<_>>()
                .join(", ")
        );
        println!("  applied");
    }

    // Step 4: whatever this run added to the driver's mode list must be a clean multiple of 8.
    let added: Vec<u32> = mode_lines(settings)
        .into_iter()
        .filter(|v| !before.contains(v))
        .collect();
    let junk: Vec<_> = added.iter().filter(|v| *v % 8 != 0).collect();
    assert!(
        junk.is_empty(),
        "fractional modes added to {settings}: {junk:?}"
    );
    println!("vdd_settings.xml: added {added:?} — all multiples of 8");

    if !was_enabled {
        println!("restoring initial state (off)");
        ok(virtual_display::disable());
    }
    println!("PASS — all three Desktop Size modes applied");
}

/// Every `<width>`/`<height>` value the driver's settings file advertises.
#[cfg(target_os = "windows")]
fn mode_lines(path: &str) -> Vec<u32> {
    let Ok(xml) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    xml.lines()
        .filter(|l| l.contains("<width>") || l.contains("<height>"))
        .filter_map(|l| {
            l.trim()
                .trim_start_matches(|c: char| !c.is_ascii_digit())
                .trim_end_matches(|c: char| !c.is_ascii_digit())
                .parse()
                .ok()
        })
        .collect()
}

#[cfg(not(target_os = "windows"))]
fn main() {
    println!("ui_size_modes is Windows-only; nothing to do.");
}
