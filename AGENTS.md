# AGENTS.md — AI Agent Context & Directives

## 1. Application Overview

**Weylus** turns any tablet, phone, or browser-enabled device into a graphic tablet, touchscreen, and true extended second display for your computer — with no native app required on the client device, but i am building a client to have advanced settings in it and to have the best connection i can, 

### Core Architecture:
- **Desktop Control Panel:** `src/gui.rs` (FLTK) — server lifecycle, IP/QR code rendering, USB adb reverse tunneling, and Virtual Display management.
- **Web Server & WebSocket:** `src/web.rs`, `src/websocket.rs` — serves the tablet client UI (`www/`) and streams low-latency fragmented MP4 H.264 video via Media Source Extensions.
- **Protocol & Transport:** `src/protocol.rs`, `src/transport/adb.rs` — bidirectionally transports touch, stylus, and keyboard events as well as RTT latency probes.
- **Display Capture & Virtual Monitors:** `src/capturable/` and `src/virtual_display/` — screen capture across Windows (DXGI), Linux (X11/PipeWire), and macOS (CoreGraphics), plus virtual-monitor control. Windows drives the signed **MTT VDD** Indirect Display Driver (`idd_ipc.rs`, over the `\\.\pipe\MTTVirtualDisplayPipe` named pipe; custom modes, no fixed-EDID ceiling); Linux scripts `xrandr`/`swaymsg`. The driver is MIT and bundled + `pnputil`-installed in-app. See `driver/README.md`.
- **Input Injection:** `src/input/` — handles uinput (Linux stylus pressure/tilt/multitouch) and modern WindowsInput (Win32 SendInput / Synthetic Pointer).

---

## 1b. Repository map — READ THE LOCAL `CONTEXT.md` FIRST

Every big folder has a light **`CONTEXT.md`** that teaches you what's there and how it's
handled. **Before exploring a folder, read its `CONTEXT.md`** instead of crawling files — it
exists so you don't have to re-derive the layout each time. Keep them light and up to date when
you materially change a folder.

| Folder | `CONTEXT.md` covers |
|---|---|
| `src/` | Rust core overview + top-level `.rs` map + video pipeline + build (points to subfolder CONTEXTs) |
| `src/capturable/` | Per-OS screen/window capture (DXGI/captrs · x11/pipewire · core_graphics) |
| `src/input/` | Input injection (WindowsInput · uinput stylus) |
| `src/transport/` | `adb.rs` USB reverse-tunnel (Windows-focused) |
| `src/virtual_display/` | Virtual monitor control (Parsec VDD today; `idd_ipc`/virtual-display-rs planned) |
| `ts/` | Vanilla-TS web client (`lib.ts`): MSE video, WS protocol, input capture → `www/static/lib.js` |
| `www/` | Static assets + HTML templates (`lib.js` is **generated**, do not hand-edit) |
| `src/video/` | Native encode pipeline: D3D11 colour conversion · Media Foundation H.264/HEVC · fMP4 muxer (O3 removed the C/FFmpeg layer; `cargo build` needs no C toolchain, MSYS2 or Bash) |
| `driver/` | Virtual-display driver orientation (README has detail) |
| `docs/` | Index of planning docs (BUILD-SPEC.md is the current source of truth) |
| `android/` | WebView-shell app (already documented) |
| `scripts/` | `generate_dragon_mark.py` brand-mark generator |

Product intention / where this is all heading: **`/BUILD-SPEC.md`** (authoritative).

---

## 2. Important Repository Context & Workflow Directives

- ⚠️ **Fork Notice:** This workspace is an independent fork of Weylus. `origin` is the owner's own repo (`Andrew-0807/Weylus`); there is no upstream to send changes to.
- 🛠️ **Verify before pushing:** Always run `cargo check`, `cargo fmt --all -- --check`, and `cargo test --bin weylus` locally. Push to `origin` only when the owner asks; never push to `master` directly or run release operations.
- 🎨 **Web Assets:** Web client source is in `ts/lib.ts` (compiled to `www/static/lib.js` via `tsc`), `www/templates/index.html`, and `www/static/style.css`.


## 3. Notes
 - Current: Android + Windows
 - Planned: Linux, way later, not now
 - Never: ios and mac