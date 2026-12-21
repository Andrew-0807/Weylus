# CONTEXT — src/

> The Rust core of Weylus: screen capture → H.264/fMP4 encode → WebSocket stream → MSE browser client, plus input injection, adb USB tunneling, and virtual-display control. Part of Weylus — see /AGENTS.md and /BUILD-SPEC.md.

## What's here (top-level .rs)
- `main.rs` — entry point (`fn main`); parses config, sets up logging, runs GUI or `--no-gui` headless. Declares all modules. DPI-awareness + gstreamer/x11 init gated per-OS. `bench` tests behind `feature = "bench"`.
- `weylus.rs` — `Weylus` struct: orchestrates the app lifecycle (`start`/`stop`), spawns the web server thread, wires encoder options.
- `web.rs` — hyper/fastwebsockets HTTP + WS server; `run(...)`. Serves `www/` assets (index/style/lib.js/fonts, `include_str!`/`include_bytes!`), handles access-code auth, upgrades to WebSocket.
- `websocket.rs` — per-client `WeylusClientHandler`; owns the video encode thread and `InputDevice`, dispatches `MessageInbound`, streams fMP4 fragments back.
- `host_power.rs` — (Windows only) one hidden message-only window per process tracks suspend/resume and display off/on; each video thread polls `host_standby_active()` and sends `MessageOutbound::HostStandby` on change.
- `protocol.rs` — serde types for the WS wire protocol: `MessageInbound`/`MessageOutbound`, pointer/wheel/keyboard events, `ClientConfiguration`, `Ping`/`Pong` RTT probes. Must stay in sync with `ts/lib.ts`.
- `video/` — native encode pipeline (no C, no FFmpeg): `mod.rs` = `VideoEncoder` facade + `PixelProvider`/`EncoderOptions`; `csc.rs` = D3D11 video-processor BGRA→NV12 + scale; `mft.rs` = Media Foundation hardware H.264/HEVC encoder; `mux.rs` = fragmented-MP4 writer (shared). Linux: `linux.rs` is mux-only, because the portal recorder's GStreamer pipeline already encoded on the GPU.
- `input_area.rs` — (Linux only) FLTK stylus-calibration overlay; `get_input_area(...)`. Borderless drag-to-map window triggered by the tablet over WS (`ChooseCustomInputAreas`), owns its own FLTK app/loop. (The old FLTK control panel was removed — replaced by the Tauri+Solid app in `desktop/`.)
- `config.rs` — clap `Config` (CLI args + serde persisted config); `get_config`/`write_config`. Platform-gated encoder flags.
- `profile.rs` — composable per-device `Profile` (BUILD-SPEC D6): orthogonal `Source`x`Input`x`VideoConfig` axes, `drawing()`/`second_display()`/`mini_pc()` presets, `ProfileStore` persists JSON per adb serial under `<config>/weylus/profiles/`.
- `log.rs` — tracing setup; bridges logs to the GUI via mpsc.

## Subfolders (each has its own CONTEXT.md)
- `capturable/` — per-OS screen/window capture (`Capturable`/`Recorder` traits).
- `input/` — input injection (`InputDevice` trait; WindowsInput vs uinput).
- `transport/` — `adb.rs` USB reverse-tunnel (Windows-focused).
- `virtual_display/` — virtual monitor control (Parsec VDD today; idd_ipc planned).
- `strings/` — bundled text assets (`uinput_error.txt`).

## Video pipeline
`Capturable::recorder()` → `Recorder::capture_gpu()` yields a D3D11 texture (or `capture()` yields a `PixelProvider` for the GDI path) → `csc::Converter` converts/scales to NV12 on the GPU → `mft::MfEncoder` encodes via the vendor's hardware MFT → `mux::Fmp4Muxer` emits one `moof`+`mdat` per frame → `websocket.rs` sends them over WS → browser MSE (`ts/lib.ts`) appends to a `<video>`.

O3 removed the C/FFmpeg layer entirely: encoding, colour conversion and MP4 muxing are Rust over `windows` crate bindings, so there is no `cc`, MSYS2 or Bash in the build.

## How it's built
- `build.rs` only compiles `ts/lib.ts` → `www/static/lib.js` (invokes `tsc.cmd`/`npx.cmd` directly, never Bash). No C is compiled and no native libraries are linked by hand; the `windows` crate supplies the Direct3D11/Media Foundation bindings.
- Verify with `cargo check`, `cargo fmt --all -- --check`, `cargo test --lib` (per /AGENTS.md). Web client: `ts/lib.ts` → `www/static/lib.js` via `tsc`.
