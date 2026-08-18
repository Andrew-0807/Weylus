# GPU zero-copy capture→encode (kill the CPU BGRA→NV12 cost)

## Why
On a *changing* screen the host burns ~30–50% of one core per second at 1080p even though
NVENC does the H.264 on the GPU. The CPU cost is **frame preparation**, not encoding:

1. DXGI staging texture → system `Vec<u8>`: full-frame ~8 MB memcpy per frame
   (`src/capturable/direct_dxgi.rs`, the `Map`+copy).
2. **BGRA→NV12 colour conversion on the CPU** via multi-threaded swscale
   (`lib/encode_video.c` `pcsc_convert`, ~1111–1200). The NVENC path deliberately feeds
   NV12 from system memory (`encode_video.c:648–655`).

The event-driven capture loop (done, see [[capture-loop-event-driven]]) fixed the *idle*
waste and the busy-spin; it does **not** touch this per-active-frame cost.

## Goal
Keep the frame on the GPU end-to-end. Target: ~0 CPU pixel work, ~0 system-RAM traffic
per frame; a few % of the 3060 for a cheap GPU copy + the encode. Minimise CPU/GPU/RAM,
stay reliable.

## Feasibility (validated against the actual built ffmpeg)
- `deps/build.sh:39-40`: Windows ffmpeg built with `--enable-nvenc --enable-ffnvcodec
  --enable-d3d11va`, **no CUDA** (dropped deliberately; `scale_cuda`/`hwupload_cuda` NOT
  compiled). So no CUDA-filter path without a toolchain-heavy rebuild.
- `deps/ffmpeg/libavcodec/nvenc.c`: nvenc **accepts `AV_PIX_FMT_D3D11` input** (`:83-94`,
  gated on `CONFIG_D3D11VA` = ON), **accepts RGB/BGRA input** and does RGB→NV12 in HW
  (`:73-78,110-115,2005-2013`), and **registers D3D11 textures** as encode surfaces,
  deriving its device from the frame's D3D11VA ctx (`:798-824,2388-2439`).

⇒ True zero-copy D3D11→nvenc is possible **with no ffmpeg rebuild**.

Correction to the code's own note (`encode_video.c:653-655`, "BGR0→nvenc was slower"):
that measured a **system-memory BGRA upload** (PCIe-bound). The zero-copy texture is
already GPU-resident → no upload → that caveat does not apply.

## The one runtime unknown (spike this first)
Does *this* ffmpeg's `d3d11va` hwframes accept **sw_format = BGRA** (so we can hand nvenc
the DXGI B8G8R8A8 texture directly), or only NV12?
- If BGRA works → pure zero-copy: DXGI texture → nvenc, HW does CSC.
- If only NV12 → do BGRA→NV12 on the GPU ourselves (D3D11 VideoProcessor or compute
  shader) into an NV12 texture, then hand *that* to nvenc. Still no CPU CSC, no system
  copy — slightly more code, same reliability.

## Design
nvenc must share the **capturer's** `ID3D11Device` (it derives its device from the frame).
So thread that device pointer from `direct_dxgi.rs` into encoder init.

Per-frame: DXGI `AcquireNextFrame` → `CopyResource` into an **owned GPU texture** (GPU→GPU,
cheap; lets us `ReleaseFrame` immediately) created with nvenc-compatible bind flags →
wrap as `AV_PIX_FMT_D3D11` AVFrame (`data[0]=texture`, `data[1]=subresource`) → nvenc.

## Reliability guardrails (hard requirements)
- **Only when `width_out == width_in`** (no downscale — the common case; auto-resolution
  already drives the virtual display to the client's native mode). Downscale → current CPU
  path unchanged.
- **Auto-fallback**: if the D3D11 encoder fails to open, or the device isn't available,
  fall back to today's system-memory NVENC/NV12 path. The GPU path is additive.
- `NULL` device from Rust ⇒ exactly current behavior (keeps every intermediate build green).

## Stages
1. **C**: `init_video_encoder` gains a `void* d3d11_device` param; new `fill_d3d11(ctx,
   tex, subresource, err)`; in `open_video`, when device≠NULL && no-scale && try_nvenc,
   set up a D3D11 hwdevice+hwframes and open nvenc with `pix_fmt=D3D11`; on any failure
   fall through to the existing NV12 setup. Rust passes NULL for now → no behavior change.
2. **Rust**: `direct_dxgi.rs` creates an owned GPU texture, copies into it, exposes the
   device pointer + current texture/subresource via new accessors + FFI.
3. **Wire**: encoder created with the capturer's device; per-frame prefers `fill_d3d11`;
   CPU path kept for downscale + hard fallback.
4. **Verify** on the 3060 with the WS probe (`scripts/wsprobe.mjs`): real A/B of CPU/RAM
   vs the current path, busy + idle, no regression on the fallback path.

## Outcome (built + tested on the RTX 3060, 2026-08-16)
Spikes resolved the unknowns:
- BGRA **and** NV12 D3D11 frames open `h264_nvenc` on this build ⇒ pure zero-copy (BGRA) chosen.
- **External textures are rejected** (`send_frame` → EINVAL). nvenc only accepts frames from its
  own D3D11 pool ⇒ **design B**: per frame `CopySubresourceRegion` the DXGI texture into an
  `av_hwframe_get_buffer` pool frame, then encode. One GPU→GPU copy, zero CPU pixels.
- C gotcha: `#define COBJMACROS` before `<d3d11.h>` (via hwcontext_d3d11va.h) or the
  `ID3D11*_Method(this,...)` helpers don't expand → LNK2019.

Implemented: `lib/encode_video.c` (`setup_d3d11_nvenc`, `fill_d3d11`, `video_encoder_is_zero_copy`,
new `d3d11_device` param on `init_video_encoder`); `src/video.rs` (`encode_d3d11`, `is_zero_copy`);
`src/capturable/direct_dxgi.rs` (`device_ptr`, `capture_texture` holding the DXGI frame across the
encode, `release_outstanding`); `Recorder::{d3d11_device,native_size,capture_gpu}` +
`GpuFrame`; `src/websocket.rs` `gpu_mode` branch (eligible = shared device && no downscale;
auto-falls back to the CPU path if the zero-copy encoder doesn't engage). Escape hatch:
`WEYLUS_NO_ZEROCOPY=1` forces the CPU path.

**Measured A/B, same display (1920×1080), same content, ~48 fps:**
- Zero-copy: **4.2% of one core**.  CPU path: **49.8% of one core**.  ⇒ ~12× less host CPU,
  plus the ~8 MB/frame system memcpy + CPU NV12 conversion eliminated.

Status: DONE and validated. Remaining: visual decode check on a real client; downscale case still
uses the CPU path (could add a GPU downscale later if needed).
