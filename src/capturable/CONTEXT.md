# CONTEXT — src/capturable/

> Per-platform screen/window capture behind the `Capturable`/`Recorder` traits. Part of Weylus — see /AGENTS.md and /BUILD-SPEC.md.

## What's here
- `mod.rs` — trait defs (`Capturable`, `Recorder`, `BoxCloneCapturable`), `Geometry` enum, and `get_capturables()` which enumerates displays for the active OS. Key entry point.
- `captrs_capture.rs` — **Windows** desktop capture via `captrs` (DXGI Desktop Duplication fallback). `CaptrsCapturable`/`CaptrsRecorder`; also `enable_dpi_awareness()` called from main.
- `direct_dxgi.rs` — **Windows** Direct DXGI zero-copy GPU capture pipeline (`DirectDxgiCapturable`/`DirectDxgiRecorder`). Provides `capture_gpu` texture sharing.
- `gpu_cursor.rs` — **Windows** shader cursor for the zero-copy path. Uses Desktop Duplication's pointer shape and position, with the GDI cursor as its fallback.
- `portal.rs` — **Linux (Hyprland)** xdg-desktop-portal ScreenCast → PipeWire → one GStreamer pipeline that scales + encodes (NVENC → VA → x264/x265) on the GPU. Implements `Recorder::capture_encoded` (Annex-B AUs, not pixels); restore token in `<config>/weylus/portal_token`. See docs/PLAN-LINUX.md.
- `win_ctx.rs` — **Windows** DXGI output enumeration (`WinCtx::get_outputs`, union rect of all monitors). Feeds both capture and `virtual_display::detect`.

## How it fits
`get_capturables()` is called by `websocket.rs`/`gui.rs` to list sources; the chosen `Capturable::recorder()` produces a `Recorder`, and `Recorder::capture()` yields a `PixelProvider` fed to `video::VideoEncoder`. Which module is active is chosen entirely by `cfg(target_os = ...)` in `mod.rs`.

The zero-copy path instead uses `Recorder::capture_gpu()` → `GpuFrame` (a raw `ID3D11Texture2D*`) fed straight to `video::VideoEncoder::encode_d3d11`. `direct_dxgi` must create its D3D11 device with `D3D11_CREATE_DEVICE_VIDEO_SUPPORT`: `video::csc` queries `ID3D11VideoDevice` off that same device to do BGRA→NV12 on the GPU, and without the flag that query fails `E_NOINTERFACE` and the encoder silently drops to the CPU path.

## Gotchas & conventions
- Heavy `cfg(target_os)` gating — the trait is cross-platform, impls are not. `Geometry::VirtualScreen` is Windows-only.
- Linux recorders encode inside their own pipeline, so `websocket.rs` feeds `capture_encoded` output to `video::VideoEncoder::push` (mux only).
- DXGI paths use `winapi`/`wio` COM ptrs. Cursor capture is a per-recorder flag.
- `Capturable` is `Box`-cloned via `BoxCloneCapturable` — keep `Clone` on new impls.

## When you change this
- Adding a source: impl `Capturable` + `Recorder`, register in `get_capturables()` under the right cfg. Run `cargo check`/`fmt`/`test` on the target OS.
