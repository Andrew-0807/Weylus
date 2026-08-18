# CONTEXT — src/

> The Rust core of Weylus: screen capture → H.264/fMP4 encode → WebSocket stream → MSE browser client, plus input injection, adb USB tunneling, and virtual-display control. Part of Weylus — see /AGENTS.md and /BUILD-SPEC.md.

## What's here (top-level .rs)
- `main.rs` — entry point (`fn main`); parses config, sets up logging, runs GUI or `--no-gui` headless. Declares all modules. DPI-awareness + gstreamer/x11 init gated per-OS. `bench` tests behind `feature = "bench"`.
- `weylus.rs` — `Weylus` struct: orchestrates the app lifecycle (`start`/`stop`), spawns the web server thread, wires encoder options.
- `web.rs` — hyper/fastwebsockets HTTP + WS server; `run(...)`. Serves `www/` assets (index/style/lib.js/fonts, `include_str!`/`include_bytes!`), handles access-code auth, upgrades to WebSocket.
- `websocket.rs` — per-client `WeylusClientHandler`; owns the video encode thread and `InputDevice`, dispatches `MessageInbound`, streams fMP4 fragments back.
- `protocol.rs` — serde types for the WS wire protocol: `MessageInbound`/`MessageOutbound`, pointer/wheel/keyboard events, `ClientConfiguration`, `Ping`/`Pong` RTT probes. Must stay in sync with `ts/lib.ts`.
- `video.rs` — `VideoEncoder` (FFI to `lib/encode_video.c`); `PixelProvider` (RGB/RGB0/BGR0 frame views); `EncoderOptions` (vaapi/nvenc/videotoolbox/mediafoundation toggles).
- `input_area.rs` — FLTK stylus-calibration overlay; `get_input_area(...)`. Borderless drag-to-map window triggered by the tablet over WS (`ChooseCustomInputAreas`), owns its own FLTK app/loop. (The old FLTK control panel was removed — replaced by the Tauri+Solid app in `desktop/`.)
- `config.rs` — clap `Config` (CLI args + serde persisted config); `get_config`/`write_config`. Platform-gated encoder flags.
- `profile.rs` — composable per-device `Profile` (BUILD-SPEC D6): orthogonal `Source`x`Input`x`VideoConfig` axes, `drawing()`/`second_display()`/`mini_pc()` presets, `ProfileStore` persists JSON per adb serial under `<config>/weylus/profiles/`.
- `log.rs` — tracing setup; bridges logs to the GUI via mpsc; FFI `init_ffmpeg_logger`.
- `cerror.rs` — `CError`/`CErrorCode` FFI error struct shared with the C code in `lib/`.

## Subfolders (each has its own CONTEXT.md)
- `capturable/` — per-OS screen/window capture (`Capturable`/`Recorder` traits).
- `input/` — input injection (`InputDevice` trait; WindowsInput vs uinput).
- `transport/` — `adb.rs` USB reverse-tunnel (Windows-focused).
- `virtual_display/` — virtual monitor control (Parsec VDD today; idd_ipc planned).
- `strings/` — bundled text assets (`uinput_error.txt`).

## Video pipeline
`Capturable::recorder()` → `Recorder::capture()` yields a `PixelProvider` → `VideoEncoder::encode` (C/FFmpeg, `lib/encode_video.c`) emits fMP4 fragments via `write_video_packet` callback → `websocket.rs` sends them over WS → browser MSE (`ts/lib.ts`) appends to a `<video>`.

## How it's built
- `build.rs` compiles the C in `lib/` (encode_video.c + uinput on Linux) and links FFmpeg; FFI declared via `extern "C"` in `video.rs`/`log.rs`/`cerror.rs`/`x11.rs`/`uinput_device.rs`.
- Verify with `cargo check`, `cargo fmt --all -- --check`, `cargo test --bin weylus` (per /AGENTS.md). Web client: `ts/lib.ts` → `www/static/lib.js` via `tsc`.
