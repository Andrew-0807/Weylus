# CONTEXT — src/virtual_display/

> Virtual-monitor (second display) detection + create/remove. Part of Weylus — see /AGENTS.md and /BUILD-SPEC.md.

## What's here
- `mod.rs` — cross-platform API: `detect()` → `DisplaySnapshot`, `enable(cfg)`/`disable()` → `VirtualDisplayResult`, `is_enabled()` → `bool`, `set_mode()` (Windows), plus `DisplayInfo`/`VirtualDisplayConfig` (default 1920×1080@165). Dispatches to per-OS `*_impl` fns by `cfg`.
  - **Windows** `detect_impl` enumerates outputs via `capturable::win_ctx::WinCtx`; enable/disable/set_mode delegate to `idd_ipc`.
  - **Linux** `detect_impl`/enable/disable shell out to `xrandr`/`cvt` (X11) or `swaymsg`/`wlr-randr` (Wayland); includes modeline parsing (unit-tested).
  - Other OSes → `UnsupportedPlatform`.
- `idd_ipc.rs`: Windows virtual display control via the signed MTT VDD IddCx driver.
  - Named pipe `\\.\pipe\MTTVirtualDisplayPipe` communicates with the driver (`SETDISPLAYCOUNT 1`, `RELOAD_DRIVER`).
  - `disable()` detaches the virtual display from the desktop with `ChangeDisplaySettingsExW`, with no elevation. The device stays plugged.
    Windows stranded in its former area move to the primary monitor (Windows leaves them off-screen). See `docs/adr/0002-detach-virtual-display-without-elevation.md`.
  - The display's position relative to the primary persists in `<config>/weylus/virtual_display_position.json` across off/on cycles and device restarts. See `docs/adr/0006-remember-the-virtual-display-position.md`.
  - `enable()` attaches the display. Only when no virtual display source exists does it query the device (locale-independent problem code), re-enable a PnP-disabled node (elevated), and plug a display through the pipe.
  - `set_active_mode` is a no-op while the display is detached, and advertises a client refresh rate that the driver lacks.
  - Round trip verified by `cargo run -p weylus --example virtual_display_toggle`.
- `elevate.rs`: per-operation `-Verb RunAs` launcher shared with the Tauri panel. The elevated side runs only a script whose SHA-256 matches. See `docs/adr/0003-verify-the-elevated-script-by-hash.md`.
- `cursor_barrier.rs`: confines the cursor to the real monitors while no device streams, so it cannot wander onto the blank virtual display (WH_MOUSE_LL hook). Also exposes `is_virtual_monitor`.

## How it fits
Any attached monitor (incl. virtual) is auto-enumerated by `capturable::get_capturables`, so it appears in the capture dropdown. The Tauri panel (`desktop/`) and the `--virtual-display` CLI flag call `detect`/`enable`/`disable`/`set_mode`.

## Gotchas & conventions
- Keep the `detect`/`enable`/`disable`/`set_mode` signatures stable.
- `disable()` detaches the display; the device node and driver files stay installed.
- The cursor barrier and capture list read attached outputs, so a detached display is invisible to both.
- The desktop **Install driver** command (`desktop/src-tauri/src/commands.rs`) owns creating the single `Root\MttVDD` node; this module only toggles an existing node. See `docs/adr/0001-create-virtual-display-device-node.md`.
