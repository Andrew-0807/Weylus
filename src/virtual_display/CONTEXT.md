# CONTEXT — src/virtual_display/

> Virtual-monitor (second display) detection + create/remove. Part of Weylus — see /AGENTS.md and /BUILD-SPEC.md.

## What's here
- `mod.rs` — cross-platform API: `detect()` → `DisplaySnapshot`, `enable(cfg)`/`disable()` → `VirtualDisplayResult`, `set_mode()` (Windows), plus `DisplayInfo`/`VirtualDisplayConfig` (default 1920×1080@165). Dispatches to per-OS `*_impl` fns by `cfg`.
  - **Windows** `detect_impl` enumerates outputs via `capturable::win_ctx::WinCtx`; enable/disable/set_mode delegate to `idd_ipc`.
  - **Linux** `detect_impl`/enable/disable shell out to `xrandr`/`cvt` (X11) or `swaymsg`/`wlr-randr` (Wayland); includes modeline parsing (unit-tested).
  - Other OSes → `UnsupportedPlatform`.
- `idd_ipc.rs` — **the built Windows path (BUILD-SPEC D4).** Drives the signed **MTT VDD** IddCx driver (VirtualDrivers/Virtual-Display-Driver, MIT) over the named pipe `\\.\pipe\MTTVirtualDisplayPipe`. Commands are bare **UTF-16LE** strings, no terminator / length prefix: `SETDISPLAYCOUNT <n>` (enable = 1) and `RELOAD_DRIVER`. Advertised resolutions live in `C:\VirtualDisplayDriver\vdd_settings.xml`; `set_active_mode` then applies the live mode via `ChangeDisplaySettingsExW`. Pipe-open failure (driver absent) → `VirtualDisplayResult::Error`; `ERROR_PIPE_BUSY` (231) gets its own message. Whole file `#[cfg(target_os = "windows")]`.
- `cursor_barrier.rs` — confines the cursor to the real monitors while no device streams, so it can't wander onto the blank virtual display (WH_MOUSE_LL hook). Also exposes `is_virtual_monitor`.

## How it fits
Any attached monitor (incl. virtual) is auto-enumerated by `capturable::get_capturables`, so it appears in the capture dropdown. The Tauri panel (`desktop/`) and the `--virtual-display` CLI flag call `detect`/`enable`/`disable`/`set_mode`. This module only creates/removes the output; capture/stream is unchanged.

## Gotchas & conventions
- Keep the `detect`/`enable`/`disable`/`set_mode` signatures stable (the desktop panel + CLI depend on them). Run `cargo check`/`fmt`/`test` (`mod.rs` has Linux modeline/config tests; `idd_ipc` asserts the UTF-16LE wire encoding).
- `SETDISPLAYCOUNT 0` is unreliable — the driver treats a zero count as invalid and often keeps one monitor; `disable()` reports the caveat instead of pretending it removed the monitor, and clears its `last_mode` cache.
- The driver reads `C:\VirtualDisplayDriver\vdd_settings.xml`; a `pnputil`-only install (no setup exe) must seed it — the panel's Install-driver command does. If it's unreadable, `ensure_resolution` warns and keeps the driver's existing modes.
- Requires the MTT VDD driver installed (named pipe present). If absent, `enable`/`disable` return `VirtualDisplayResult::Error` with an install hint — never panic.
