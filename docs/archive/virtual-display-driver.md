# Virtual Display Driver — sub-project

> **Status: partly planned.** The desktop app ships an **experimental** "Virtual Display"
> section (display enumeration + guidance). On **Windows the shipped control path is Parsec VDD**
> (`src/virtual_display/parsec_vdd.rs`); the **virtual-display-rs / `idd_ipc.rs` Named-Pipe
> integration in §2 and §6 is planned (BUILD-SPEC D4), not built — `idd_ipc.rs` does not exist
> yet.** The OS-level drivers described here are a separate, per-OS deliverable that must be built
> and (on Windows) code-signed outside this Rust crate. The design content below is kept as the
> roadmap.

This document specifies how Weylus turns a tablet into a **true second display** — an extended
desktop, not a mirror of an existing screen. This is the roadmap; see `/BUILD-SPEC.md` (D4,
open question #6) for the current authoritative intent.

---

## 1. How it plugs into Weylus (the easy part)

Weylus already streams **any** attached monitor. On the app side there is essentially nothing
new to build for capture/stream:

- `src/capturable/get_capturables()` enumerates every display. On Windows it walks the DXGI
  outputs (`WinCtx::get_outputs()`); on Linux it uses X11 / PipeWire; on macOS CoreGraphics.
- Therefore a virtual monitor created by a driver **appears automatically** in the tablet's
  capture dropdown and in the desktop panel's new *Virtual Display* section
  (`src/virtual_display/mod.rs` → `detect()`), with no change to the `Capturable` trait.

So the whole of Phase 5 reduces to: **make a virtual monitor exist**, per OS. Everything
downstream (capture, encode, stream, input mapping) is the existing pipeline.

---

## 2. Windows — reuse the signed virtual-display-rs IDD

**Approach:** a user-mode **Indirect Display Driver** (WDDM IDD, `IddCx`) exposes a virtual
monitor; Windows treats it as a real display, so DXGI/desktop-duplication captures it like any
other. This is the modern, Microsoft-sanctioned path (legacy mirror drivers are deprecated).

**Decision: Weylus does not ship its own driver.** Writing a correct IddCx driver means the full
callback surface + a swapchain-drain thread, and distribution requires an **EV code-signing cert
+ Microsoft Partner Center attestation**. [`virtual-display-rs`](https://github.com/MolotovCherry/virtual-display-rs)
(MIT) already provides all of this with **signed prebuilt installers**, so Weylus reuses it.

**Control surface (planned):** Weylus would drive it over the driver's Named Pipe
(`\\.\pipe\virtualdisplaydriver`) — a JSON command terminated by a `0x4` byte — in a future
`src/virtual_display/idd_ipc.rs`. Enable sends `Notify` with the desired monitor+modes; disable
sends `Remove`. **This is not implemented yet**; today's Windows control path is Parsec VDD
(`src/virtual_display/parsec_vdd.rs`). Setup for end users lives in `driver/README.md`.

**Ceiling:** the wire format is hand-encoded and coupled to virtual-display-rs's `driver-ipc`
crate. If it drifts, depend on that crate directly. End-to-end capture has not been verified
against a live installed driver in this repo.

---

## 3. Linux — virtual outputs (no kernel driver needed)

Linux can synthesize outputs without a signed driver; the mechanism depends on the display
server:

- **Xorg (Intel/modesetting `VirtualHeads`):** configure `Option "VirtualHeads" "1"` (or use a
  driver that exposes `VIRTUAL1`), then script it live:
  ```sh
  xrandr --addmode  VIRTUAL1 1920x1080
  xrandr --output   VIRTUAL1 --mode 1920x1080 --right-of eDP-1
  # teardown: xrandr --output VIRTUAL1 --off
  ```
- **GNOME / mutter (Wayland):** use a **headless/virtual** output via mutter's
  `org.gnome.Mutter.DisplayConfig` D-Bus API (virtual monitor support in recent mutter), or run
  a headless mutter instance.
- **wlroots / sway:** create a headless output at runtime
  (`swaymsg create_output` / the wlroots headless backend), then position it with
  `wlr-randr`.

`src/virtual_display/mod.rs` already parses `xrandr --listmonitors` for detection; the Linux
*enable* path (add/position/remove a VIRTUAL head) is the remaining implementation work and is
naturally scriptable via `xrandr`/`wlr-randr`/D-Bus.

---

## 4. macOS — out of scope (best-effort)

No sanctioned virtual-display API without a signed system extension; advanced display support on
macOS stays best-effort and feature-gated, consistent with the rest of the project.

---

## 5. Definition of done

- A virtual monitor can be enabled on **Windows + Linux**, appears as an extended desktop, and is
  driven from the tablet via the existing capturable/stream path.
- Driver delivered as a **documented sub-project** (this file) with app-side integration behind a
  clearly labelled **experimental** toggle.
- Signing strategy chosen and documented for the Windows IDD.

## 6. Current status in this repo

- ✅ App-side detection + panel section (`src/virtual_display/`, `src/gui.rs` Virtual Display section; gated by `--show-virtual-display-section`, default off).
- ✅ Capturable integration is automatic (any virtual monitor is already enumerated).
- ✅ GUI controls — "Enable Display" and "Disable Display" buttons wired in desktop control panel (`src/gui.rs`).
- ✅ Windows control path (shipped): `src/virtual_display/parsec_vdd.rs` drives the
  user-installed **Parsec Virtual Display Adapter** via device IOCTLs (fixed EDID / no
  custom modes — the pixelation ceiling BUILD-SPEC D4 aims to remove).
- ⏳ **Planned (not built):** Windows IPC client `src/virtual_display/idd_ipc.rs`
  speaking the **virtual-display-rs** Named Pipe protocol (`\\.\pipe\virtualdisplaydriver`).
  This file does not exist yet.
- ⚠️ **Windows driver is not shipped by Weylus.** The planned path reuses the external,
  signed [virtual-display-rs](https://github.com/MolotovCherry/virtual-display-rs)
  driver; the user installs it (see `driver/README.md`). A previous in-repo C++
  IddCx stub (`driver/windows-idd/`) was non-functional scaffolding — missing the
  mandatory IddCx callbacks, swapchain processing, and a valid INF — and has been
  removed rather than finished.
- ⚠️ Linux virtual-output *enable* automation (`mod.rs`): X11 `xrandr`/`cvt` and
  Sway/wlr-randr paths are implemented but **best-effort and untested against a
  live server** — X11 `VIRTUAL1` needs `Option "VirtualHeads"` in the Xorg config,
  which is not automatable.
