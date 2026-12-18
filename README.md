# Weylus (fork)

Weylus turns an Android tablet or phone into a graphics tablet, a touchscreen, and a true
extended second display for your computer. The computer streams its screen as low-latency
H.264 or H.265 video; the tablet sends pen, touch and keyboard input back.

This is an independent fork of [Weylus](https://github.com/H-M-H/Weylus) by HMH (H-M-H). It is
not affiliated with upstream and does not track it. The upstream goal was "no app, works
everywhere"; this fork targets two host platforms and one client platform and tunes them for
picture quality and a steady frame rate.

## Features

- Pressure- and tilt-sensitive stylus input, multitouch, mouse and keyboard injection.
- Extended desktop on a virtual monitor (not a mirror), or mirroring of an existing monitor.
- GPU capture and hardware encoding on both host platforms, with H.264 and H.265 (HEVC). The
  client gets HEVC when its decoder supports `hvc1`, otherwise H.264.
- USB connection through an `adb reverse` tunnel, or Wi-Fi over the LAN.
- Per-device profiles, stored on the PC and keyed by adb serial. A profile combines three
  independent settings: source (mirror a monitor or use a virtual one), input (none, pointer or
  stylus) and video (resolution, frame rate, letterbox). "Drawing" and "Second Display" are
  presets built from them.
- A desktop control panel (Tauri + SolidJS) that lives in the tray, detects devices as they are
  plugged in, and launches the Android app.
- Optional access code for LAN use.

## Platform support

| Platform | Role | Status |
|---|---|---|
| Windows 10 and later | Host | Supported |
| Linux, Hyprland (Wayland) | Host | New on the `linux-support` branch, beta |
| Android | Client | Supported (native app, or any browser) |
| Linux on X11, GNOME, KDE, sway | Host | Not supported |
| macOS, iOS | Host or client | Never supported |

Any browser that supports Media Source Extensions can open the client page, but the Android app
is the tested client.

### Windows host

- Capture: DXGI Desktop Duplication, zero-copy on the GPU (the frame stays a D3D11 texture).
- Colour conversion and scaling: D3D11 video processor (BGRA to NV12).
- Encode: Media Foundation hardware H.264 or HEVC encoder from the GPU vendor.
- Virtual display: the signed, MIT-licensed
  [MTT VDD](https://github.com/VirtualDrivers/Virtual-Display-Driver) Indirect Display Driver,
  which supports custom modes such as 2560x1440 at 90 Hz. See [driver/README.md](driver/README.md).
- Input: Win32 synthetic pointer (pen with pressure, tilt and rotation; multitouch) and
  `SendInput` for mouse and keyboard.

### Linux host (Hyprland only, beta)

- Capture: xdg-desktop-portal-hyprland ScreenCast, delivered by PipeWire as DMA-BUF and imported
  by GStreamer GL, so frames stay on the GPU.
- Encode: NVENC H.264 or H.265 through GStreamer (`nvh264enc`/`nvh265enc`). If NVENC is not
  available Weylus falls back to VA-API (`vah264lpenc`/`vah265lpenc`, then
  `vah264enc`/`vah265enc`), then to `x264enc`/`x265enc` on the CPU.
- Muxing: the same Rust fragmented-MP4 muxer the Windows build uses.
- Input: uinput through the `evdev` crate (stylus, multitouch, mouse and keyboard devices).
- Virtual display: a Hyprland headless output named `WEYLUS-1`, created with
  `hyprctl output create headless WEYLUS-1` and given its mode with `hyprctl eval hl.monitor(...)`.
- X11 is not supported.

Verified so far on one machine (Hyprland 0.57.2, RTX 3060): capture to NVENC H.264 and H.265 to
fMP4 end to end through the real server and a scripted WebSocket client; zero-copy DMA-BUF
import; bitrate holding the cap; repeated client sessions with flat server memory; uinput mouse
and pen landing on both a physical output and `WEYLUS-1`; headless capture of `WEYLUS-1` at
1920x1080@90 with no dropped frames and p99 frame interval 12.6-13.4 ms (moving test pattern, idle
GPU). Under heavy load from other GPU programs the frame rate drops sharply.

Not verified yet:

- Touch and keyboard input.
- A real browser or tablet session.
- That the Windows build still compiles with the Linux changes (needs a Windows machine).
- Whether the desktop control panel builds on Linux.

## Quick start

The server listens on port 1701 by default. The tablet loads the client from
`http://<host>:1701`.

### Windows

1. Build the binaries (see [Building from source](#building-from-source)), or install the desktop
   app from an installer produced by `scripts/build_release.ps1`.
2. Start the desktop app. To use the tablet as a second display, open
   **Settings → Install driver** in the panel once. This stages the MTT VDD driver with `pnputil`
   after one UAC prompt.
3. For USB: enable USB debugging on the tablet, make sure `adb` is on `PATH`, and plug the tablet
   in. The panel sets up `adb reverse`, launches the Android app, and starts streaming. The
   first time a device connects it starts in Drawing mode and asks once whether it should be
   Drawing or Second Display.
4. For Wi-Fi: open `http://<pc-ip>:1701` in the Android app or a browser on the tablet.

Without the panel, the plain server binary works too:

```sh
weylus --no-gui --usb-link --virtual-display 2560x1440@90
adb reverse tcp:1701 tcp:1701
```

Then open `http://127.0.0.1:1701` on the tablet.

### Linux (Hyprland)

Requirements:

- GStreamer with gst-plugins-bad (the `nvcodec` and `opengl` plugins) and the PipeWire GStreamer
  plugin (gst-plugin-pipewire).
- xdg-desktop-portal-hyprland, with this in `~/.config/hypr/xdph.conf`:

  ```
  screencopy {
      max_fps = 144
      allow_token_by_default = true
  }
  ```

  Set `max_fps` to the highest refresh rate you stream at: any lower cap also caps Weylus. Do not
  use `0`: xdph 1.5 then advertises the refresh rate in millihertz (144000 fps), PipeWire format
  negotiation fails, and no video arrives. `allow_token_by_default = true`
  is optional and makes the portal keep the permission between sessions.
- Write access to `/dev/uinput`, usually by adding your user to the `input` group (or a udev
  rule).

Run the server:

```sh
weylus --no-gui
```

Add `--virtual-display 2560x1440@90` to create the `WEYLUS-1` headless output on start; it is
removed again when Weylus exits. `--virtual-display off` removes it and exits.

The first capture of each output opens the Hyprland share picker; pick the output you want to
stream (for the virtual display, pick `WEYLUS-1`). Weylus saves a restore token in
`~/.config/weylus/` and later sessions reconnect without the picker.

Connect the tablet over Wi-Fi (`http://<pc-ip>:1701`) or over USB with
`adb reverse tcp:1701 tcp:1701` and `http://127.0.0.1:1701`.

### Android client

The app (`com.weylus.shell`, Android 8.0 / API 26 and later) has two front ends:

- `NativeStreamActivity`: a native `MediaCodec` + `SurfaceView` client. This is what the desktop
  panel launches over USB.
- `MainActivity`: a full-screen WebView that loads the same web client a browser would. It also
  holds the LAN address for Wi-Fi use.

Both ask Android for sustained performance and the panel's highest refresh rate, and drop those
requests when battery saver is on.

When the desktop panel is given an APK path, it installs the app over USB on a device that does
not have it yet (bundling the APK into the installer is still open work, see
`docs/REMAINING.md`). To build the APK yourself, see below. Any MSE-capable browser on the tablet
also works as a client.

## Building from source

### Server (Rust)

```sh
cargo build --release
```

The binary is `target/release/weylus`. No C toolchain, FFmpeg, MSYS2 or Bash is needed: the
Windows encoder is Rust over the `windows` crate, and the Linux encoder is GStreamer through its
Rust bindings. On Linux the GStreamer development packages must be installed.

The web client is TypeScript. `build.rs` compiles `ts/lib.ts` to `www/static/lib.js` with `tsc`
(or `npx tsc`) whenever `lib.ts` is newer, and fails if neither is available. `lib.js` is not
checked in, so a fresh clone needs TypeScript (`npm i -g typescript`).

### Desktop control panel (Tauri)

```sh
cd desktop
npm install
npm run tauri build
```

`npm run dev` starts the Vite dev server for the UI alone. The installer targets are MSI and
NSIS. The panel is a member of the root Cargo workspace and links the `weylus` library directly.

### Android app

```sh
cd android
./gradlew assembleRelease
```

Gradle needs JDK 17 to 21. Release signing reads `android/keystore.properties` or the
`WEYLUS_KEYSTORE*` environment variables, and falls back to the debug key if neither is set.

### Release bundle (Windows)

`scripts/build_release.ps1` builds the APK, stages the driver and adb, and runs
`npm --prefix desktop run tauri build` to produce the installer.

## Command-line options

Options of the `weylus` server binary (run `weylus --help` for the full list):

| Option | Meaning |
|---|---|
| `--no-gui` | Run headless and start the server immediately. |
| `--bind-address <ADDR>` | Address to listen on (default `0.0.0.0`). |
| `--web-port <PORT>` | Web and WebSocket port (default `1701`). |
| `--access-code <CODE>` | Require this code before the client loads. |
| `--usb-link` | Tune for USB: steady high quality, adaptive quality off. |
| `--virtual-display [WxH@R]` | Create a virtual display on start (default `1920x1080@165`); `off` removes it. |
| `--try-nvenc` | Try NVIDIA NVENC (Windows and Linux). |
| `--try-mediafoundation` | Try Media Foundation hardware encoding (Windows only). |
| `--wayland-support` | Wayland/PipeWire support flag (Linux only). |
| `--custom-index-html`, `--custom-style-css`, `--custom-lib-js`, `--custom-access-html` | Serve your own client files. |
| `--print-index-html`, `--print-style-css`, `--print-lib-js`, `--print-access-html` | Print the built-in client files. |
| `--completions <SHELL>` | Print shell completions (bash, elvish, fish, powershell, zsh). |

Settings are also persisted in `weylus.toml` in the Weylus config directory
(`~/.config/weylus/` on Linux).

## Architecture

```text
host                                                        tablet
capture ──> colour convert + scale ──> encode ──> fMP4 mux ──> WebSocket ──> MSE <video>
                                                                  │          or MediaCodec
input injection <──────────── pointer / pen / touch / keys <──────┘
```

- Windows: DXGI texture → D3D11 video processor → Media Foundation encoder → `video/mux.rs`.
- Linux: portal ScreenCast → PipeWire DMA-BUF → one GStreamer pipeline (GL upload, scale,
  NVENC/VA-API/x264) → Annex-B access units → `video/mux.rs`. Rust only handles compressed
  frames.
- The muxer emits one `moof` + `mdat` fragment per frame. `src/websocket.rs` sends them to the
  client, which appends them to a Media Source buffer (`ts/lib.ts`) or decodes them with
  `MediaCodec` (Android native client).
- Input events, round-trip-time probes and configuration messages travel back over the same
  WebSocket. Their types live in `src/protocol.rs` and must match `ts/lib.ts`.
- Over USB, `adb reverse tcp:<port>` makes the tablet's `127.0.0.1:<port>` reach the host, so the
  protocol is the same as on Wi-Fi.

## Repository layout

| Path | Contents |
|---|---|
| `src/` | Rust core: server (`web.rs`, `websocket.rs`), wire protocol, config, profiles |
| `src/capturable/` | Screen capture: DXGI (Windows), portal + PipeWire + GStreamer (Linux) |
| `src/video/` | Encoders (D3D11 + Media Foundation on Windows; mux-only on Linux) and the fMP4 muxer |
| `src/input/` | Input injection: Win32 pointer/`SendInput`, uinput |
| `src/virtual_display/` | Virtual monitor control: MTT VDD (Windows), Hyprland headless output (Linux) |
| `src/transport/` | `adb` device listing, reverse tunnel and app launch |
| `ts/` | Web client source (`lib.ts`) |
| `www/` | Client HTML templates, CSS, fonts; generated `static/lib.js` |
| `desktop/` | Tauri + SolidJS + Tailwind desktop control panel |
| `android/` | Android client app |
| `driver/` | Notes on the Windows virtual display driver |
| `docs/` | Specs, plans and ADRs. Start with `docs/BUILD-SPEC.md`, `docs/REMAINING.md`, `docs/PLAN-LINUX.md` |
| `scripts/` | Release build and measurement scripts |

Most folders have a `CONTEXT.md` that describes what is in them.

## Development

Before committing, run:

```sh
cargo check
cargo fmt --all -- --check
cargo test --lib
```

Platform code is gated with `cfg(target_os)`, so run the checks on the platform you changed.
Edit the web client in `ts/lib.ts`, never `www/static/lib.js`. Profiling hooks are behind the
`instrumentation` Cargo feature and compile out by default.

## License

AGPL-3.0-or-later, as in upstream Weylus. Original work copyright HMH (H-M-H); see
[upstream Weylus](https://github.com/H-M-H/Weylus). The MTT VDD driver is a separate project
under the MIT license.
