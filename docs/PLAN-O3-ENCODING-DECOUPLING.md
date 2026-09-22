# PLAN: O3 Encoding Layer Decoupling

Implementation plan for `docs/SPEC-O3-ENCODING-DECOUPLING.md`.

## 0. What actually constrains the replacement

Traced end to end before choosing anything:

- `get_capturables()` (`src/capturable/mod.rs:100`) has only a `cfg(windows)` arm. **O3 is a
  Windows-only problem.** VAAPI / VideoToolbox / libx264 are dead code paths, not features to port.
- Wire format is fixed by the clients: `ts/lib.ts:1655` feeds MSE `video/mp4; codecs="avc1.4D403D"`,
  and the Android client decodes the same fMP4 stream. The muxer output must stay
  `ftyp` + `empty_moov` + one `moof`/`mdat` per frame (`lib/encode_video.c:1019`, `:1127`).
- The API `websocket.rs` consumes is small: `new / encode / encode_d3d11 / check_size /
  encoder_name / is_zero_copy` + a `FnMut(&[u8])` byte sink. Keep it identical and
  `websocket.rs` needs **zero** changes.
- Three things live inside the C layer, not one: the **encoder**, the **fMP4 muxer**, and
  **colour conversion + scaling** (swscale filtergraph, `ParallelCsc`, `scale_cuda`).
  Each needs a separate answer.

## 1. Decisions

### D1 — Encoder: Media Foundation H.264/HEVC MFT via the `windows` crate

Not direct NVENC SDK bindings. `nvidia-video-codec-sdk` runs `bindgen` at build time, which needs
libclang, which reintroduces a C toolchain and fails spec goal #1. The `windows` crate ships
prebuilt metadata, no C, no codegen.

The vendor MFTs (NVIDIA, Intel, AMD) wrap NVENC/QuickSync/VCE, so hardware encode is preserved.
`lib/encode_video.c:846` already proves `h264_mf` opens and works on this machine.

MFT accepts D3D11 textures directly via `IMFDXGIDeviceManager` + `MFCreateDXGISurfaceBuffer`, so
the zero-copy path survives.

### D2 — CSC + scaling: `ID3D11VideoProcessor::VideoProcessorBlt`

One hardware blt does BGRA→NV12 **and** downscale. This deletes swscale, the three-scaler
filtergraph, the entire `ParallelCsc` block (`encode_video.c:1343-1478`), and `scale_cuda` in one
move. The current zero-copy path already pays a `CopySubresourceRegion` per frame
(`encode_video.c:1501`); a blt is the same order of cost and stays entirely on the GPU.

Skip the blt when no scale is needed *and* the MFT advertises `MFVideoFormat_ARGB32` input.

### D3 — Muxer: hand-written fMP4, no crate

~300 lines: `ftyp`, `moov` (empty, `avcC`/`hvcC` built from the MFT's
`MF_MT_MPEG_SEQUENCE_HEADER`), then `moof`+`mdat` per frame with `tfdt` carrying ms pts.
`mse_fmp4` is unmaintained and we need exact control over `default_base_moof` and `tfdt` to keep
the existing clients byte-compatible. This is the one place where writing it beats a dependency.

Fiddly bit to budget for: MF emits **Annex-B** start codes; `avcC` needs **length-prefixed**
NALs plus SPS/PPS extracted into the decoder config record. ~40 lines, but it is exactly where a
silent black-screen bug would hide.

### D4 — CPU `PixelProvider` path folds into the same pipeline

Upload BGRA into a `D3D11_USAGE_DYNAMIC` texture (Map + memcpy), then D2 + D1 as normal. One
pipeline, not two. Only `GdiRecorder` (`captrs_capture.rs:454`) still feeds it.

### D5 — `build.rs` still shells out to bash for `tsc`

`build.rs:65` runs `bash -c tsc` on Windows. The spec's inventory misses this, but acceptance
criterion #4 ("does not require Bash") fails without it. Invoke `tsc.cmd` / `npx.cmd` directly.

## 2. Target layout

```
src/video/
  mod.rs    VideoEncoder facade — same public API websocket.rs already calls
  mft.rs    Media Foundation encoder: device manager, async MFT event loop, CODECAPI tuning
  csc.rs    D3D11 VideoProcessor: BGRA -> NV12 (+ scale); BGRA upload for the CPU path
  mux.rs    fragmented MP4 writer + Annex-B -> AVCC
```

~1100 LOC replacing 1580 lines of C plus all of `deps/`.

## 3. Phases (one per review cycle)

- **P1 `mux.rs`** — fMP4 writer. Check: unit test feeds a canned SPS/PPS + fake NAL, asserts box
  layout and that `avcC` round-trips.
- **P2 `mft.rs`** — MF H.264 encoder, NV12 in, Annex-B out. Check: `#[ignore]` test encodes 10 real
  captured frames, asserts hardware MFT name + bytes out.
- **P3 `csc.rs`** — VideoProcessor blt. Check: blt a known-colour texture, read back, assert luma.
- **P4 facade** — wire P1-P3 behind the existing `VideoEncoder` API. `websocket.rs` untouched.
  Gate with `WEYLUS_NATIVE_ENCODER=1` so the C path stays available for A/B.
- **P5 demolition** — delete `deps/`, `lib/`, `src/cerror.rs`, the C/ffmpeg half of `build.rs`,
  `cc` build-dep, `ffmpeg-system` + `va-static` features, `try_vaapi` / `try_videotoolbox`,
  the `--try-vaapi` / `--try-videotoolbox` flags; fix D5; update `AGENTS.md`, `src/CONTEXT.md`,
  `src/capturable/CONTEXT.md`.

P5 only after P4 measures at parity. Deleting the C path first removes the only reference point.

## 3a. Implemented (2026-09-22)

All five phases are in. What the build actually taught us, beyond the plan:

- **R2 was the real work, as predicted.** The crux is that a `METransformNeedInput` event
  routinely arrives while draining the *previous* frame's output. Dropping it deadlocks the next
  `encode` against a transform that already asked for its frame, so `MfEncoder` carries a
  `pending_need_input` counter across calls.
- **`CreateVideoProcessorInputView` rejects `BIND_SHADER_RESOURCE` textures** on this NVIDIA
  driver (E_INVALIDARG); `BIND_RENDER_TARGET` works. Found by instrumenting, not guessing.
- **The capturer's D3D11 device lacked `D3D11_CREATE_DEVICE_VIDEO_SUPPORT`**, so
  `ID3D11VideoDevice` would have failed `E_NOINTERFACE` and silently killed the zero-copy path.
  `direct_dxgi.rs` now sets it; this coupling is documented in `src/capturable/CONTEXT.md`.
- **D2 paid off wider than planned**: because the video processor scales as well as converts, the
  CPU path also scales on the GPU. swscale, the filtergraph, `ParallelCsc` and `scale_cuda` all
  died for one component.
- **Deviation from the phase gate**: P5 ran without the P4 parity measurement this plan asked for.
  The C encoder is gone, so an A/B against it now needs a git revert. R1 is therefore *unretired* —
  see below.

Verified on hardware (`cargo test --lib -- --ignored video::`): NVIDIA H.264 and HEVC Encoder MFTs
both open; BGRA red converts to exactly BT.709 studio Y=63 U=102 V=240; 30 submitted frames yield
30 `moof`/`mdat` fragments after one `ftyp`/`moov`; real 1440p DXGI capture streams zero-copy;
ffprobe/ffmpeg independently demux and decode both paths with zero errors, `has_b_frames=0` and
H.264 level 5.1 at 2560x1440 (inside the 5.2 Android ceiling, so R4 is retired too).
`weylus.exe` dropped from 32 MB (static ffmpeg+x264) to 9.7 MB.

### Two bugs found only by testing on the real device

Both were invisible to the host-side metrics, which reported `queue_depth 0` and zero drops
throughout. Host metrics prove the *server* kept up; they say nothing about the client's timeline.

1. **Duplicate timestamps.** `submit()` sampled wall-clock milliseconds, so two frames landing in
   the same millisecond (routine on the zero-copy path) produced two fragments claiming the same
   instant. The client silently keeps one; ffmpeg rejects the stream as non-monotonic. Fixed by
   forcing strictly increasing pts, with a second guard in the muxer where `tfdt` is written.

2. **Sample-duration holes — the one the user actually saw, as periodic freezing.** The muxer
   predicted each sample's duration from the *previous* inter-frame gap. That looks obviously
   right and is wrong: the gap before a frame says nothing about the gap after it, so every
   frame-rate dip left the sample ending before the next one began. Measured: 18 of 29 frames left
   holes totalling 425ms in a 3s clip. A hole stalls the video element with no error anywhere.

   The fix is **not** simply over-covering. Sweeping a fixed hold on the device showed both
   directions hurt, and by very different amounts:

   | hold | presented fps | dropped | p99 frame interval |
   |------|---------------|---------|--------------------|
   | 8ms  | 3.6           | 55%     | 775ms |
   | 12ms | 50.6          | 7%      | 33ms |
   | 16ms | 58.0          | 6%      | 33ms |
   | 24ms | 55.7          | 9%      | 50ms |
   | 250ms| 43.0          | 23%     | 386ms |

   Too short punches holes (catastrophic); too long lets the element's clock run ahead so arriving
   frames are late and get dropped (gradual). The optimum sits just above the real frame interval,
   so the shipped muxer sizes the hold from the max of the last 8 gaps, clamped to 16-250ms. That
   measures identically to the best fixed value (56.5 vs 56.7 presented fps) while also covering a
   30fps source, where a fixed 16ms would reproduce the catastrophic 8ms case.

## 4. Risks

- **R1 — latency/quality regression. RETIRED 2026-09-22 by measurement.** The old C encoder was
  rebuilt from `f1b1599` in a worktree and A/B'd against the new pipeline on the same tablet and
  the same synthetic workload (an animated window on the 2280x1280 virtual display):

  | metric | pre-O3 (C/ffmpeg `h264_nvenc`) | O3 (native Rust MFT) |
  |--------|-------------------------------|----------------------|
  | capture fps | 76.3 | 74.9 |
  | presented fps (client) | 57.9 | 57.5 |
  | dropped ratio (client) | 0.077 | 0.066 |
  | encode ms p50 | 5.21 | 6.08 |
  | p99 frame interval | 33.3ms | 33.4ms |

  Parity: marginally fewer dropped frames, 0.87ms more encode time per frame, identical frame
  pacing. Note both builds cap around 58 presented fps with ~7% drops at this resolution, so that
  ceiling is the tablet's WebView, not the encoder. `e2e_latency_ms` ranged 2.8-33ms across every
  trial regardless of build; it is a WebSocket RTT probe and too noisy to draw conclusions from.

  Unsettable CODECAPI properties on the NVIDIA MFT (`AVEncCommonLowLatency`,
  `AVEncMPVDefaultBPictureCount`) turned out not to matter: `MF_LOW_LATENCY` on the transform
  covers them, and ffprobe confirms `has_b_frames=0`, so there is no reordering delay.
- **R2 — async MFT event loop.** Hardware MFTs are asynchronous: `MF_TRANSFORM_ASYNC_UNLOCK`, then
  a `METransformNeedInput` / `METransformHaveOutput` event pump, not the sync
  `ProcessInput`/`ProcessOutput` loop. Largest single chunk of real complexity in P2.
- **R3 — HEVC MFT may be absent** (needs the HEVC Video Extension on some systems). Probe at open,
  fall back to H.264, report it through `encoder_name()` exactly as today.
- **R4 — level selection.** `encode_video.c:206` documents that a wrong H.264 level renders black on
  Android decoders. MF picks the level itself from resolution + bitrate; verify on real hardware at
  1440p and 4K, do not assume.
- **R5 — `peak_bitrate_cap()` is calibration, not incidental.** Port the formula
  (`encode_video.c:554`) verbatim, knob intact.
