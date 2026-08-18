# CONTEXT — src/input/

> Input injection: turns client pointer/wheel/keyboard events into OS-level input, per platform. Part of Weylus — see /AGENTS.md and /BUILD-SPEC.md.

## What's here
- `mod.rs` — module declarations, gated by `cfg(target_os)`.
- `device.rs` — the `InputDevice` trait (`send_pointer_event`/`send_wheel_event`/`send_keyboard_event`/`set_capturable`/`device_type`) and `InputDeviceType` enum. The cross-platform contract.
- `windows_input.rs` — **Windows** `WindowsInput`: direct Win32 synthetic pointer (pen with pressure/tilt/rotation + multitouch map) and `SendInput` (mouse buttons/wheel, DOM keycode to Virtual Key mapping + Unicode fallback). Cleans up synthetic handles on drop without memory leaks.
- `dummy_device.rs` — `DummyInputDevice`: zero-dependency no-op fallback for non-Windows platforms when uinput is unavailable.
- `uinput_device.rs` — **Linux** uinput device (stylus pressure/tilt, multitouch, mouse, keyboard) via FFI to C uinput helpers in `lib/`.
- `uinput_keys.rs` — **Linux** keycode mapping tables (`#[allow(dead_code)]`).

## How it fits
`websocket.rs` constructs one `Box<dyn InputDevice>` per client and forwards decoded `MessageInbound` events to it. The device maps normalized client coordinates onto the active `Capturable`'s `Geometry` before injecting. Platform selection is by `cfg`: Windows → `WindowsInput`, Linux → `UInputDevice` (or dummy fallback), else `DummyInputDevice`.

## Gotchas & conventions
- `uinput_device.rs` uses `extern "C"` FFI + `CError`; the C side is compiled by `build.rs` and only exists on Linux. uinput requires accessible `/dev/uinput` (see `strings/uinput_error.txt`).
- `windows_input.rs` holds raw Win32 handles and does `unsafe` synthetic-pointer / `SendInput` calls; coordinate math depends on `Geometry::VirtualScreen`.
- Event structs (`PointerEvent`, etc.) come from `protocol.rs` — changing them touches the TS client too.

## When you change this
- Keep the `InputDevice` trait honored across all impls. Run `cargo check`/`fmt`/`test` on the target OS (Windows/Linux paths won't compile cross-platform).
