# COMPLETED_CHANGES.md — Archived Implementation Log & Architecture Reference

> **Status:** ARCHIVED RECORD (All items below are implemented, tested, and landed in the codebase).  
> **Last Updated:** 2026-08-16  
> **Companion Documents:** [`/BUILD-SPEC.md`](../../BUILD-SPEC.md), [`docs/REMAINING.md`](../REMAINING.md)

---

## 1. Executive Summary of Changes

Weylus has been modernized from a legacy browser-mirroring utility into a high-performance, dual-purpose **Graphics Tablet & Second Display** system designed for seamless Windows + Android operation.

### Major Milestones Landed:
1. **Desktop Control Panel Rewrite:** Replaced legacy FLTK GUI with a modern, tray-resident [Tauri 2 + SolidJS + Tailwind](file:///G:/projects/Weylus/desktop/) application.
2. **Android Native Container:** Created a dedicated, standalone Gradle-buildable [Android WebView Shell](file:///G:/projects/Weylus/android/) with game performance optimizations and high refresh rate lock.
3. **Hardware Indirect Display Driver (IDD) Integration:** Implemented custom-mode virtual monitor driver IPC ([`src/virtual_display/idd_ipc.rs`](file:///G:/projects/Weylus/src/virtual_display/idd_ipc.rs)) using the MTT VDD Named Pipe (`\\.\pipe\MTTVirtualDisplayPipe`), replacing legacy fixed-EDID Parsec VDD.
4. **Zero-Touch USB Plumbing:** Added push-based device watcher ([`src/transport/watcher.rs`](file:///G:/projects/Weylus/src/transport/watcher.rs)) using `adb track-devices`, automatic reverse-tunnel creation, and one-time first-contact prompt.
5. **Composable Per-Device Profiles:** Designed orthogonal Source × Input × Video configuration axes stored per adb serial ([`src/profile.rs`](file:///G:/projects/Weylus/src/profile.rs)).
6. **Luminous Glass Design System:** Overhauled the tablet web client ([`www/`](file:///G:/projects/Weylus/www/), [`ts/lib.ts`](file:///G:/projects/Weylus/ts/lib.ts)) and desktop panel with a unified frosted-glass aesthetic, token contract, and role branching.
7. **Auto-Resolution & Auto-FPS Pipeline:** Implemented client viewport physical auto-detection (P1) and dynamic host virtual-monitor mode switching via `vdd_settings.xml` and `ChangeDisplaySettingsEx` (P2).
8. **Two-Sided Performance Telemetry:** Built zero-cost gated instrumentation ([`src/metrics.rs`](file:///G:/projects/Weylus/src/metrics.rs), `?perf=1` HUD in `ts/lib.ts`) measuring host encode pipeline and client presented FPS / jitter.

---

## 2. Detailed Component Implementations

### A. Desktop Layer (`desktop/`, `src/gui.rs` removal)
- **Tauri 2 Architecture:** Root repository converted into a Cargo workspace with `desktop/src-tauri` consuming the root `weylus` crate as a library target.
- **Tray-First Agent:** Operates silently in the Windows system tray with right-click menu (`Open`, `Start`, `Stop`, `Quit`), left-click toggle, and window close-to-tray behavior ([`desktop/src-tauri/src/main.rs`](file:///G:/projects/Weylus/desktop/src-tauri/src/main.rs)).
- **UI Components:** Built in SolidJS + Tailwind CSS:
  - [`ProfileEditor.tsx`](file:///G:/projects/Weylus/desktop/src/components/ProfileEditor.tsx): Edit source, input injection, custom resolution, FPS, and letterboxing per device.
  - [`FirstContactPrompt.tsx`](file:///G:/projects/Weylus/desktop/src/components/FirstContactPrompt.tsx): One-time dismissible prompt on unknown USB connection to select Drawing or Second Display.
  - [`ui.tsx`](file:///G:/projects/Weylus/desktop/src/components/ui.tsx): Frosted-glass sheets, wells, toggles, status pills, and buttons.
- **Wired Backend Commands:** [`desktop/src-tauri/src/commands.rs`](file:///G:/projects/Weylus/desktop/src-tauri/src/commands.rs) manages server lifecycle, access codes, virtual display activation, profile store queries, and device watcher events.

### B. Virtual Monitor & Capture Layer (`src/virtual_display/`, `src/capturable/`)
- **MTT VDD Driver IPC ([`src/virtual_display/idd_ipc.rs`](file:///G:/projects/Weylus/src/virtual_display/idd_ipc.rs)):**
  - Communicates over `\\.\pipe\MTTVirtualDisplayPipe` via UTF-16LE command frames.
  - Supports `SETDISPLAYCOUNT <n>` and `RELOAD_DRIVER`.
  - Non-elevated editing of `C:\VirtualDisplayDriver\vdd_settings.xml` to dynamically inject required resolution modes.
- **Cursor Barrier ([`src/virtual_display/cursor_barrier.rs`](file:///G:/projects/Weylus/src/virtual_display/cursor_barrier.rs)):**
  - Installs a low-level mouse hook (`WH_MOUSE_LL`) that clamps mouse movement to physical display bounds while the virtual display is active but unconnected.
  - Prevents windows and mouse pointers from wandering onto the blank virtual display without triggering GPU mode-sets (eliminates screen flicker).
- **Auto-Resolution P2:** Seamlessly matches Windows virtual display resolution to client tablet physical viewport dimensions.

### C. Transport & USB Management (`src/transport/`)
- **Event-Driven Device Watcher ([`src/transport/watcher.rs`](file:///G:/projects/Weylus/src/transport/watcher.rs)):**
  - Connects directly to the adb server socket at `127.0.0.1:5037` using the `host:track-devices` push protocol.
  - Eliminates polling and manual "Refresh" buttons.
  - Auto-configures `adb reverse tcp:<port>` and launches the Android shell via `am start` with targeted query parameters (`?role=...&link=usb`).
- **Silent Windows Execution ([`src/transport/adb.rs`](file:///G:/projects/Weylus/src/transport/adb.rs)):**
  - All adb shell-outs pass `CREATE_NO_WINDOW` (`0x0800_0000`) flag to prevent console window popups.

### D. Android Shell Client (`android/`)
- **Pure Native SDK Shell:**
  - Standalone Gradle project (`minSdk 30`, `targetSdk 34`), zero external androidx dependencies.
  - Single [`MainActivity.kt`](file:///G:/projects/Weylus/android/app/src/main/kotlin/com/weylus/shell/MainActivity.kt) hosting a full-screen hardware-accelerated WebView.
- **Performance Optimizations:**
  - `android:appCategory="game"` declared in `AndroidManifest.xml`.
  - `window.setSustainedPerformanceMode(true)` to eliminate thermal throttling and clock jitter.
  - `requestHighRefreshRate()` dynamically locks the display to the panel's maximum refresh rate (e.g. 144 Hz).
- **Benchmarking / Native Decoder Harness:**
  - Built [`NativeStreamActivity.kt`](file:///G:/projects/Weylus/android/app/src/main/kotlin/com/weylus/shell/NativeStreamActivity.kt) to directly demux fMP4 NAL units into `MediaCodec` and render to `SurfaceView` for latency and throughput validation.

### E. Tablet Web Client & Frontend Design (`ts/`, `www/`)
- **Luminous Glass Design System:**
  - Modernized [`www/templates/index.html`](file:///G:/projects/Weylus/www/templates/index.html) and [`www/static/style.css`](file:///G:/projects/Weylus/www/static/style.css) with glassmorphism tokens, electric ink violet accents, and self-hosted Geist fonts.
  - Preserved 100% of DOM element IDs and interaction contracts with [`ts/lib.ts`](file:///G:/projects/Weylus/ts/lib.ts).
- **Role Branching (D7):**
  - Parses `?role=display` vs `?role=drawing`.
  - In passive display mode, activates `body.role-display` (hides input canvases, toolbars, settings) and detaches pointer/touch handlers to minimize CPU consumption on the video path.
- **Link Optimization (D5):**
  - `?link=usb` disables adaptive downscaling, holding fixed 1:1 stream quality over high-throughput USB loopback.
- **Instrumentation & Perf HUD (D12):**
  - `?perf=1` activates client-side HUD monitoring `requestVideoFrameCallback`, p99 jitter, dropped frame ratio, and correlated host encode metrics.

### F. Settings Unification & PC→Client Sync (2026-08-16) — see [`settings-unification.md`](settings-unification.md)
- **Single source of truth for the video + input axes:** [`shell_url()`](file:///G:/projects/Weylus/src/transport/watcher.rs) now carries the per-device Profile to the client as `?w=&h=&fps=&input=`, so a change made in the desktop ProfileEditor is reflected on the Android client (previously only `?role` and `?capturable` were passed — the client used its own localStorage sliders).
- **Managed mode in the client ([`ts/lib.ts`](file:///G:/projects/Weylus/ts/lib.ts)):** when launched by the desktop (params present) the client applies the PC's absolute resolution/fps, maps `?input=` onto Mouse/Stylus/Touch, pins quality steady (adaptive off, D5), and hides the now-redundant `.server-owned` controls. A standalone LAN browser (no params) keeps them editable.
- **Desktop de-duplication:** collapsed settings that appeared in *both* the main panel and the gear sheet into a single home — panel = status only, [`SettingsSheet.tsx`](file:///G:/projects/Weylus/desktop/src/components/SettingsSheet.tsx) owns all configuration; fixed a same-class in-app desync (two independent `startMin` signals). Removed the read-only "Target" resolution echo that duplicated the ProfileEditor.
- **Dead-control removal:** deleted the web client's **Refresh** button (violated D8) and the **Enable uinput** toggle (Linux-only), plus their `lib.ts` wiring.
- **Release shipped:** `assembleRelease` APK installed on-device and staged into `desktop/src-tauri/resources/`; Tauri MSI + NSIS installers produced under repo-root `target/release/bundle/`.

---

## 3. Reference Index of Archived Planning Documents

| Document | Original Focus | Outcome |
|---|---|---|
| [`docs/archive/modernization-plan.md`](file:///G:/projects/Weylus/docs/archive/modernization-plan.md) | Initial 5-phase roadmap | Phases 1–5 completed; goals superseded by `BUILD-SPEC.md`. |
| [`docs/archive/frontend-redesign-orchestration.md`](file:///G:/projects/Weylus/docs/archive/frontend-redesign-orchestration.md) | Multi-agent tablet UI redesign | Completed and verified across browsers. |
| [`docs/archive/redesign-contract.md`](file:///G:/projects/Weylus/docs/archive/redesign-contract.md) | Design tokens & DOM contracts | Frozen into CSS tokens and shared with desktop app. |
| [`docs/archive/virtual-display-driver.md`](file:///G:/projects/Weylus/docs/archive/virtual-display-driver.md) | IDD driver architecture | Implemented via `idd_ipc.rs` + MTT VDD named pipe. |
| [`docs/archive/android-shell-plan.md`](file:///G:/projects/Weylus/docs/archive/android-shell-plan.md) | Android WebView container spec | Built in `android/` with game/refresh optimizations. |
| [`docs/archive/auto-resolution.md`](file:///G:/projects/Weylus/docs/archive/auto-resolution.md) | Viewport auto-matching plan | P1 client & P2 host dynamic mode-set landed and verified. |
| [`docs/archive/second-display-perf-audit.md`](file:///G:/projects/Weylus/docs/archive/second-display-perf-audit.md) | Hardware performance benchmark | Verified 1080p120; identified DPI scaling artifacts. |
| [`docs/archive/settings-unification.md`](file:///G:/projects/Weylus/docs/archive/settings-unification.md) | Cross-surface settings audit, PC→client sync, dead-control removal, release build | Landed; MSI + NSIS installers produced. |
