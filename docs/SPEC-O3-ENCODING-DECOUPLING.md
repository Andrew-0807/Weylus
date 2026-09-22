# SPEC: O3 Encoding Layer Decoupling

## 1. End Goal
The objective of O3 is to completely eliminate all remaining upstream C code, FFmpeg/x264 dependencies, and shell-based build scripts. 

When O3 is finished:
1. The repository requires zero C toolchains (`cc`, MSYS2, MinGW, or Bash) to build on Windows.
2. All video encoding and packaging runs natively in Rust or via direct platform APIs (such as Windows Media Foundation or NVENC bindings).
3. The root build produces a working executable via a single standard `cargo build` command without running external dependency scripts.
4. All remaining upstream code remnants from H-M-H/Weylus are gone.

---

## 2. Inventory of What Must Be Removed

### 2.1 Dependencies and External Tooling (`deps/`)
The entire `deps/` directory must be removed once the C encoder is replaced:
- `deps/clean.sh` and `deps/clean_all.sh`
- `deps/download.sh` and `deps/build.sh`
- `deps/ffmpeg.sh`
- `deps/x264.sh`
- `deps/libva.sh`
- `deps/nv-codec-headers.sh`
- `deps/hashes.sh`, `deps/refs.sh`, `deps/update_hashes.sh`
- `deps/awk.patch`, `deps/command_limit.patch`
- `deps/dist_windows/` (prebuilt FFmpeg and x264 artifacts)
- `deps/CONTEXT.md`

### 2.2 C Source Code (`lib/`)
The entire `lib/` directory must be removed:
- `lib/encode_video.c`: The 750+ line C encoding and fragmented MP4 muxing wrapper.
- `lib/error.c` and `lib/error.h`: Upstream C error struct and helpers.
- `lib/log.c` and `lib/log.h`: Upstream C logging helpers and FFI callback bridge.
- `lib/CONTEXT.md`

### 2.3 Build Script (`build.rs`)
Remove all C compilation and FFmpeg link directives:
- `fn build_ffmpeg`: Invocation of MSYS2/Bash scripts.
- `dist_dir` path resolution pointing to `deps/dist_*`.
- `cc::Build` compilation of `lib/encode_video.c`.
- `cc::Build` compilation of `lib/error.c`.
- `cc::Build` compilation of `lib/log.c`.
- `cargo:rustc-link-lib` directives for FFmpeg libraries (`avcodec`, `avformat`, `avutil`, `swscale`, `avdevice`, `avfilter`, `swresample`).
- `cargo:rustc-link-lib` directives for `x264`.
- `cargo:rustc-link-search` pointing to `dist_dir/lib`.
- Optional NPP (CUDA) link libraries if unused.

### 2.4 Rust C-FFI Bridge Modules (`src/`)

#### A. `src/cerror.rs`
- Delete `src/cerror.rs` entirely.
- Remove `pub mod cerror;` from `src/lib.rs`.

#### B. `src/log.rs`
- Remove the `extern "C" fn log_msg(...)` callback passed to C.
- Remove all `extern "C"` FFI bindings connecting Rust tracing to `lib/log.h`.

#### C. `src/video.rs`
Remove all `extern "C"` declarations and references to the C encoder:
- Foreign function declarations:
  - `video_encoder_init`
  - `video_encoder_destroy`
  - `video_encoder_encode`
  - `video_encoder_encode_gpu`
  - `video_encoder_adjust_bitrate`
  - `video_encoder_drain`
- Struct pointer fields:
  - Remove `opaque: *mut c_void` from `VideoEncoder`.
- Buffer packing:
  - Remove C buffer passing logic in `VideoEncoder::encode`.
- Encoder configuration flags tied to upstream:
  - Remove `try_vaapi` and `try_videotoolbox` fields from `EncoderOptions`.

#### D. `src/capturable/mod.rs` & `src/capturable/direct_dxgi.rs`
- Review `GpuFrame` and `Recorder::d3d11_device`:
  - Retain the GPU texture handle exchange if the new encoder supports zero-copy D3D11 textures, but decouple the handle type from the C void pointer.

#### E. `src/websocket.rs`
- Remove references to `CErrorCode`.
- Update `handle_video` so it interfaces purely with the replacement native encoder API instead of calling C FFI lifecycle hooks.

#### F. `src/config.rs` & `src/main.rs`
- Remove obsolete command-line flags:
  - `--try-vaapi` (Linux legacy)
  - `--try-videotoolbox` (macOS legacy)
- Update help strings and defaults to reflect the new Windows encoder.

### 2.5 Cargo Configuration (`Cargo.toml`)
- Remove `cc = "^1.1"` from `[build-dependencies]` if no other C code is needed.
- Remove features:
  - `ffmpeg-system = []`
  - `va-static = []`

### 2.6 Documentation and System Context
- Update `AGENTS.md` to remove references to `lib/` and C encode layer.
- Update `src/CONTEXT.md` to reflect pure Rust/native architecture.

---

## 3. Acceptance Criteria for Completion
1. Zero `.c` or `.h` files exist in the repository tree.
2. Zero shell scripts exist in `deps/`.
3. `cargo check` and `cargo test --bin weylus` pass with zero compiler warnings and zero errors.
4. Building from a clean checkout on Windows does not require Bash, MSYS2, or external C dependencies.
5. The video pipeline continues to emit fragmented MP4 / H.264 (and HEVC where supported) chunks readable by the client browser or Android shell.
