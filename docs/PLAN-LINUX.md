# PLAN-LINUX — Linux host support (branch `linux-support`)

> Status: PROPOSED (2026-12-18). Supersedes the "Linux: way later" note in /AGENTS.md §3 once accepted.

## Where we start

- `cargo check` on Linux fails **only** in `src/video/` (`csc.rs`, `mft.rs`, `mod.rs`: D3D11 + Media Foundation).
  Everything else already has `cfg(target_os)` gates.
- `video/mux.rs` is pure Rust and already muxes **H.264 and HEVC** from Annex-B → fMP4. Keep it as is.
- Upstream Linux code (X11/XShm C capture, gstreamer pipewire capture, C uinput, FFmpeg encoder) was deleted in
  `3d33d3d` / `3c4dca6`. We do **not** restore it: it copied every frame through system RAM and needed a C toolchain.

## Design: one GPU-resident pipeline, no frame ever touches our heap

```text
xdg-desktop-portal ScreenCast (monitor | VIRTUAL source)
  -> pipewiresrc (DMA-BUF)  -> GPU encoder (H.264 or H.265) -> appsink (Annex-B AU)
  -> mux::Fmp4Muxer (existing) -> websocket (existing)
```

The whole capture → colour convert → scale → encode chain is one GStreamer pipeline. Rust only sees
compressed access units (a few KB per frame), so RAM is flat and there are no per-frame copies.

| Concern | Choice | Why |
|---|---|---|
| Capture | Portal ScreenCast via `ashpd` (pure Rust) → PipeWire fd → `pipewiresrc` | Only supported way on Wayland (GNOME/KDE/sway/Hyprland); DMA-BUF zero copy |
| Virtual display | Portal `SourceType::Virtual` (GNOME 46+, KDE 6) | Compositor makes the virtual monitor **and** streams it: no driver, no `xrandr` hacks. sway/Hyprland: `create_output` / `hyprctl output create headless`, then capture as a monitor |
| Encoder | Picked by probing elements in order: `nvh264enc`/`nvh265enc` (NVENC) → `vah264lpenc`/`vah265lpenc`, `vah264enc`/`vah265enc` (Intel/AMD VA) → `x264enc`/`x265enc` (CPU, zerolatency) | Same fallback logic as the MFT path; HEVC falls back to H.264 the way `hevc_opens_or_falls_back_cleanly` already expects |
| Low latency | No B-frames, `zerolatency`/ultra-low-latency presets, CBR with existing `peak_bitrate_cap`, `appsink max-buffers=1 drop=true sync=false`, `pipewiresrc always-copy=false` | Never queue more than one frame anywhere |
| Static screen | PipeWire only delivers frames on damage → `capture_changed` returns `None` naturally | Same idle CPU/bandwidth win as DXGI |
| Input | `uinput` through the `evdev` crate (pure Rust): one stylus (pressure/tilt), one multitouch, one mouse, one keyboard device | Replaces 916 lines of Rust + C; no C build. Needs `input` group / udev rule on `/dev/uinput` |
| X11 | Not supported in v1 | Every target desktop is Wayland now; X11 would need a second capture path |

## NVENC (first-class on NVIDIA)

`nvh264enc` / `nvh265enc` (GStreamer `nvcodec`) drive NVENC directly through the driver's `libnvidia-encode`,
with frames kept in CUDA memory. No VA-API shim, no CPU copy. Verified present on the dev box (RTX 3060, driver 620).

Settings, both codecs:
`preset=p1 tune=ultra-low-latency rc-mode=cbr bframes=0 rc-lookahead=0 zerolatency=true aud=false`,
`bitrate` from the existing `peak_bitrate_cap`, a long GOP with on-demand keyframes (a `force-key-unit` event when a client
joins or reports loss), and `h264parse`/`h265parse config-interval=-1` so every keyframe carries its parameter sets for the muxer.

HEVC is offered when the client's MSE says `hvc1` is playable; otherwise H.264. Same rule as Windows.

shortcut: NVENC through GStreamer, not the raw Video Codec SDK. Upgrade to direct `nvEncodeAPI` calls only if
measured encoder latency is above ~2 ms per frame at 1440p90, because that also means writing DMA-BUF→CUDA interop ourselves.

## Code changes (smallest set)

1. `src/video/mod.rs`: gate `csc`/`mft` and the D3D11 bits behind `cfg(windows)`; add `#[cfg(target_os = "linux")] mod gst;`
   with a `VideoEncoder` of the same surface (`new`, `encode`, `check_size`, `encoder_name`).
2. `src/capturable/portal.rs`: `PortalCapturable` (monitor / virtual) whose recorder owns the GStreamer pipeline.
   Encoding happens inside the recorder's pipeline, so the Linux recorder hands back encoded AUs. That needs one
   new `Recorder` method (`capture_encoded`), defaulting to `None` so Windows is untouched.
3. `src/input/uinput.rs`: `InputDevice` impl on `evdev::uinput::VirtualDevice`.
4. `src/virtual_display/`: Linux backend = "open a portal session with `SourceType::Virtual`".
5. `Cargo.toml` `[target.'cfg(target_os = "linux")'.dependencies]`: `gstreamer`, `gstreamer-app`, `ashpd`, `evdev`.
6. `build.rs`: unchanged. `lib.js` is gitignored, so a build needs TypeScript (a fallback to an existing lib.js was tried and reverted).
7. Desktop (Tauri) app: check it builds on Linux; adb transport already compiles.

## Order and acceptance

1. Compiles on Linux (`cargo check`, `cargo test --bin weylus`); Windows tests unchanged.
2. Mirror a monitor to the browser client at 1080p60 with H.264 and H.265 on NVENC (dev box: RTX 3060).
3. Stylus pressure + multitouch over uinput.
4. Virtual second display on KDE/GNOME.
5. Same hardware bar as REMAINING Task 3 (≥90 fps, p99 ≤13 ms, <1% drops), plus host RSS staying flat over 10 min.

## Decisions (2026-12-18)

- **Hyprland only** for now (xdg-desktop-portal-hyprland). Wayland only, no X11.
- xdph `screencopy { max_fps = <highest refresh> }`. A lower cap silently caps Weylus; `0` makes xdph 1.5
  advertise the refresh in mHz (144000 fps) and negotiation fails.
- xdph 1.5 waits at least 6 ms between frame copies (`std::clamp(..., 6.0, 1000.0)` in Screencopy.cpp, still in
  master Dec 2026). At 144 Hz (6.94 ms) any copy over ~0.94 ms misses the next frame: 3000x2120@144 delivers
  exactly 72 fps while Hyprland renders 144. Fix is lowering that floor to 0 in xdph.
- GPU floor at 3000x2120@144 HEVC (RTX 3060, `nvidia-smi pmon`, synthetic `gltestsrc` with no capture): NVENC
  59-60% at preset p1, which is the hardware cost of encoding 916 Mpix/s. sm is 11-14% for `glcolorconvert` and
  19% with NVENC. Feeding NVENC RGBA directly is no cheaper (sm 20%, its own conversion) and in Weylus dropped
  to ~94 fps, so NV12 via GL stays. Usage scales with frames that change: a static desktop with an animated
  wallpaper and bar is ~15 fps, sm ~5%, NVENC ~9%.
- Verified on the dev box: PipeWire negotiates DMA-BUF (`AR24`, NVIDIA modifier) and `glupload` imports it
  directly, so capture → NVENC is zero-copy. NVENC H.264 and H.265 at 2560×1440 both stream and mux.
- `glcolorscale` only scales RGBA, so the downscale chain is RGBA → scale → NV12 and is inserted only when needed.

## Status (2026-12-18, branch `linux-support`)

Verified on the dev box (Hyprland 0.57.2, RTX 3060, driver 620):
- Capture → NVENC H.264/H.265 → fMP4 end to end through the real server and a scripted WS client;
  ffprobe decodes every fragment. First frame 0.4–0.7 s after Config.
- Zero-copy: PipeWire DMA-BUF (`AR24`, NVIDIA modifier) imported by `glupload`.
- Bitrate holds the cap once the client fps is declared (H.264 ~15 Mbps, H.265 ~23 Mbps at 1440p, cap 26.5).
- Back-to-back client sessions; server RSS flat at ~150 MB across 6 sessions (anon heap ~55–75 MB
  mid-stream; the rest is NVIDIA driver mappings and shared libs).
- uinput mouse/pen land within 1 px on DP-1 and on the WEYLUS-1 headless output.
- WEYLUS-1 headless capture at 1920x1080@90: no dropped frames, p99 12.6-13.4 ms (bar 13 ms), once
  pacing moved from videorate to PipeWire `max-framerate`. With another program holding the GPU at
  100% it fell to ~10-13 fps with 1 s gaps.
- xdph paces only roughly below the output refresh (45 fps asked, ~57 delivered).

Not yet verified:
- Touch (multitouch DOWN would click the live desktop) and keyboard.
- A real browser/tablet session, and Windows `cargo check` (needs a Windows box).
