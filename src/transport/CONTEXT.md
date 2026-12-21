# CONTEXT — src/transport/

> Alternative transports for reaching Weylus from a tablet; today just the Android-over-USB path via `adb`. Part of Weylus — see /AGENTS.md and /BUILD-SPEC.md.

## What's here
- `mod.rs` — thin module doc; declares `adb`. A transport just sets up plumbing so the tablet browser reaches the normal Weylus web server, then tears it down. No protocol change — same HTTP/WebSocket over USB as over Wi-Fi.
- `adb.rs` — shells out to the `adb` binary on `PATH`. `AdbDevice` (serial/state/model, `is_ready`/`label`), device listing, and `adb reverse tcp:<port>` reverse-tunnel setup/teardown so the tablet reaches `http://127.0.0.1:<web_port>`.

## How it fits
`gui.rs` invokes these functions directly from button callbacks (calls are synchronous and quick). Establishing a reverse tunnel lets the phone's browser hit the loopback web server with no Wi-Fi — faster and more reliable than wireless.

## Gotchas & conventions
- **Windows-focused:** every `adb` `Command` goes through `adb_command()`, which sets `CREATE_NO_WINDOW` (`0x0800_0000`) under `cfg(target_os = "windows")` so adb shell-outs don't flash a console window. Preserve this pattern on any new adb call.
- Deliberately no Rust adb client crate — behavior matches the user's own `adb` install. `adb` must be on `PATH`.
- `watcher.rs` follows `adb track-devices` and connects a device on plug-in only when its Profile has `auto_connect` on. A device with no Profile, or with it off, gets nothing: no install request, no tunnel, no launch. The app is installed on plug-in only for devices with `auto_connect` on, otherwise only when you press **open app** or pick a role in the panel.

## When you change this
- Route new adb invocations through `adb_command()`. Run `cargo check`/`fmt`/`test`. Test on Windows with a real device to confirm no console flash.
