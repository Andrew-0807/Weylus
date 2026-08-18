# CONTEXT — lib/

> The native C layer: H.264 fragmented-MP4 video encoding via ffmpeg/libav, plus error/log shims bridged to Rust. Part of Weylus — see /AGENTS.md and /BUILD-SPEC.md.

## What's here
- `encode_video.c` — the whole encoder. Builds an in-memory fMP4 muxer (`movflags=frag_custom+empty_moov+default_base_moof`), one fragment per frame for low latency. Tries HW encoders in order then falls back to `libx264`: VAAPI (Linux), `h264_mf` MediaFoundation (Windows), `h264_nvenc` (NVENC), `h264_videotoolbox` (macOS). Each guarded by `HAS_*` defines set in build.rs. Scale/pixfmt conversion via avfilter graphs (`Scalers`: bgr0/rgb0/rgb inputs). Output bytes go to Rust via the `write_video_packet` AVIO callback.
- `error.h` / `error.c` — `Error{ code; char error_str[1024] }` + `ERROR(...)` / `OK_OR_ABORT(...)` macros. Mirrors Rust's `CError` (`src/cerror.rs`); functions take `Error*` out-params instead of returning codes.
- `log.h` / `log.c` — `log_error/warn/info/debug/trace` C funcs that forward to Rust `log_*_rust` (in `src/log.rs`). `log_callback` + `init_ffmpeg_logger()` route libav's own logs through the same path.
- `linux/` — Linux-only C: `uinput.c` (stylus/touch injection), `xcapture.c`, `xhelper.c/.h` (X11 capture). `uinput_info.md` is reference notes. Compiled only when `target_os == "linux"`.

## How it fits
build.rs compiles these with the `cc` crate into static libs `video`, `error`, `log` (+ `linux`), links them into the `weylus` binary, and links the ffmpeg/x264 archives from `deps/dist_<os>/lib`. Includes come from `deps/dist_<os>/include`. The C↔Rust boundary is **hand-written `extern "C"`** (see `src/video.rs`, `src/log.rs`) — **no bindgen**; structs (`CError`) are manually kept in sync with the C `Error`. Rust owns the frame data and packet-sink callback; C owns the libav contexts.

## Gotchas & conventions
- `deps/` MUST be built first — these files `#include <libavcodec/...>` from `dist_<os>/include` and link its archives. Fresh machine: run deps build before `cargo build`.
- HW-encoder presence is compile-time via `HAS_NVENC/HAS_VAAPI/HAS_MEDIAFOUNDATION/HAS_VIDEOTOOLBOX` / `HAS_LIBNPP` in build.rs — must match how ffmpeg was configured in `deps/build.sh`.
- Any new `extern "C"` fn or struct field must be edited on BOTH sides by hand (no codegen).
- Output width/height forced even (`% 2`); encoder tuned for latency (no B-frames, `zerolatency`/`ull`, gop 12).

## When you change this
- Edit a `.c/.h` → `cargo build` (build.rs has `rerun-if-changed` on each file).
- Change an FFI signature/struct → update the matching Rust `extern "C"`/`CError` too, then `cargo check`.
- Add/remove an ffmpeg feature → also update `deps/build.sh` configure flags and the `HAS_*` defines.
