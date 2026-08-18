# CONTEXT — src/capturable/

> Per-platform screen/window capture behind the `Capturable`/`Recorder` traits. Part of Weylus — see /AGENTS.md and /BUILD-SPEC.md.

## What's here
- `mod.rs` — trait defs (`Capturable`, `Recorder`, `BoxCloneCapturable`), `Geometry` enum, and `get_capturables(...)` which enumerates displays/windows for the active OS. Key entry point.
- `captrs_capture.rs` — **Windows** desktop capture via `captrs` (DXGI Desktop Duplication). `CaptrsCapturable`/`CaptrsRecorder`; also `enable_dpi_awareness()` called from main.
- `win_ctx.rs` — **Windows** DXGI output enumeration (`WinCtx::get_outputs`, union rect of all monitors). Feeds both capture and `virtual_display::detect`.
- `x11.rs` — **Linux** X11 capture (`X11Context`); FFI to Xlib.
- `pipewire.rs` — **Linux** Wayland capture over PipeWire; used when `wayland_support` is on.
- `remote_desktop_dbus.rs` — **Linux** xdg-desktop-portal ScreenCast dbus helper for pipewire (`#[allow(dead_code)]`).
- `core_graphics.rs` — **macOS** CoreGraphics display/window capture (`get_displays`/`get_windows`). Present but macOS is "never" per /AGENTS.md.
- `testsrc.rs` — synthetic test pattern (`TestCapturable`, RGB/RGB0/BGR0); only listed at DEBUG log level.

## How it fits
`get_capturables()` is called by `websocket.rs`/`gui.rs` to list sources; the chosen `Capturable::recorder()` produces a `Recorder`, and `Recorder::capture()` yields a `PixelProvider` fed to `video::VideoEncoder`. Which module is active is chosen entirely by `cfg(target_os = ...)` in `mod.rs`.

## Gotchas & conventions
- Heavy `cfg(target_os)` gating — the trait is cross-platform, impls are not. `Geometry::VirtualScreen` is Windows-only.
- x11/core_graphics use raw FFI + `unsafe`; DXGI paths use `winapi`/`wio` COM ptrs. Cursor capture is a per-recorder flag.
- `Capturable` is `Box`-cloned via `BoxCloneCapturable` — keep `Clone` on new impls.

## When you change this
- Adding a source: impl `Capturable` + `Recorder`, register in `get_capturables()` under the right cfg. Run `cargo check`/`fmt`/`test` on the target OS.
