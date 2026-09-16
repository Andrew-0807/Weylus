# CONTEXT — src/virtual_display/

> Virtual-monitor (second display) detection + create/remove. Part of Weylus — see /AGENTS.md and /BUILD-SPEC.md.

## What's here
- `mod.rs` — cross-platform API: `detect()` → `DisplaySnapshot`, `enable(cfg)`/`disable()` → `VirtualDisplayResult`, `is_enabled()` → `bool`, `set_mode()` (Windows), plus `DisplayInfo`/`VirtualDisplayConfig` (default 1920×1080@165). Dispatches to per-OS `*_impl` fns by `cfg`.
  - **Windows** `detect_impl` enumerates outputs via `capturable::win_ctx::WinCtx`; enable/disable/set_mode delegate to `idd_ipc`.
  - **Linux** `detect_impl`/enable/disable shell out to `xrandr`/`cvt` (X11) or `swaymsg`/`wlr-randr` (Wayland); includes modeline parsing (unit-tested).
  - Other OSes → `UnsupportedPlatform`.
- `idd_ipc.rs`: Windows virtual display control via the signed MTT VDD IddCx driver.
  - Named pipe `\\.\pipe\MTTVirtualDisplayPipe` communicates with the driver (`SETDISPLAYCOUNT 1`, `RELOAD_DRIVER`).
  - `disable()` disables the PnP device node via `pnputil /disable-device` so the virtual monitor device ceases to exist completely in Windows, without uninstalling driver files.
  - `enable()` re-enables the PnP device node via `pnputil /enable-device`, waits for the named pipe, and attaches the monitor to the desktop topology.
  - Round trip verified by `cargo run -p weylus --example virtual_display_toggle`.
- `cursor_barrier.rs`: confines the cursor to the real monitors while no device streams, so it cannot wander onto the blank virtual display (WH_MOUSE_LL hook). Also exposes `is_virtual_monitor`.

## How it fits
Any attached monitor (incl. virtual) is auto-enumerated by `capturable::get_capturables`, so it appears in the capture dropdown. The Tauri panel (`desktop/`) and the `--virtual-display` CLI flag call `detect`/`enable`/`disable`/`set_mode`.

## Gotchas & conventions
- Keep the `detect`/`enable`/`disable`/`set_mode` signatures stable.
- `disable()` disables the PnP device node directly; driver files remain installed.
- `enable()` re-enables the device node and waits for pipe initialization before attaching.
