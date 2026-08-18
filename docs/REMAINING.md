# REMAINING.md — Unified Remaining Work & Roadmap

> **Status:** ACTIVE & AUTHORITATIVE (Single source of truth for all pending work).  
> **Last Updated:** 2026-08-16  
> **Source Spec:** [`/BUILD-SPEC.md`](../BUILD-SPEC.md) · **Archived History:** [`docs/archive/COMPLETED_CHANGES.md`](archive/COMPLETED_CHANGES.md)

---

## Overview

The core architecture, data model, protocols, desktop agent (Tauri+Solid), Android shell, video pipeline tuning, instrumentation, and virtual display driver IPC are **built and integrated**. 

This document unifies **all remaining tasks** across the codebase into a single actionable tracker.

---

## 1. Actionable Tasks (Ranked by Priority)

### 📌 Task 1: Package Signed VDD Driver & APK into Desktop Installer (BUILD-SPEC D1, D13)
* **Goal:** Enable single-click onboarding for friends: running the Windows installer automatically installs the signed virtual display driver, while plugging in an Android device automatically sideloads `com.weylus.shell.apk` over USB if missing.
* **Status:** Tauri bundle configuration exists ([`desktop/src-tauri/tauri.conf.json`](file:///G:/projects/Weylus/desktop/src-tauri/tauri.conf.json)); external binary drop-in & NSIS hooks pending.
* **Files to Touch:**
  - [`desktop/src-tauri/tauri.conf.json`](file:///G:/projects/Weylus/desktop/src-tauri/tauri.conf.json): Add driver installer executable and `app-release.apk` to `"bundle": { "resources": [...] }`.
  - [`desktop/src-tauri/src/main.rs`](file:///G:/projects/Weylus/desktop/src-tauri/src/main.rs#L106-L109): Resolve the bundled APK path at runtime and pass to [`WatcherConfig.apk_path`](file:///G:/projects/Weylus/src/transport/watcher.rs#L57-L62).
  - Custom NSIS section (or Tauri setup hook) to silently run the virtual display driver installer on initial setup.
* **Acceptance Criteria:**
  - Running the built `.msi` / `.exe` installs Weylus with autostart enabled and registers the MTT VDD driver.
  - Plugging in an authorized Android device without the shell installed automatically triggers `adb install` of the bundled APK and opens the stream.

---

### 📌 Task 2: Auto-Resolution Mode Snapping Filter (Refinement to Auto-Resolution P2)
* **Goal:** Prevent raw browser viewports (e.g. `2700×1907`) from polluting `C:\VirtualDisplayDriver\vdd_settings.xml` with non-standard display modes.
* **Status:** Identified during P1+P2 auto-resolution verification ([`docs/archive/auto-resolution.md`](file:///G:/projects/Weylus/docs/archive/auto-resolution.md)).
* **Files to Touch:**
  - [`src/websocket.rs`](file:///G:/projects/Weylus/src/websocket.rs) / [`src/virtual_display/idd_ipc.rs`](file:///G:/projects/Weylus/src/virtual_display/idd_ipc.rs): Filter `ClientConfiguration` mode requests to snap to the nearest standard aspect ratio and clean resolution mode (e.g. 1920×1080, 2560×1440, 3200×1440, 3840×2160) before calling `ensure_resolution`.
* **Acceptance Criteria:**
  - Connecting with unusual browser window or device viewport sizes snaps to a clean resolution entry in `vdd_settings.xml`.
  - Virtual display mode set succeeds without generating duplicate or odd fractional modes.

---

### 📌 Task 3: End-to-End Hardware Verification at 2560×1440 @ 90 FPS Constant (BUILD-SPEC D5)
* **Goal:** Verify that the end-to-end stream meets the defined quality bar on real hardware over USB.
* **Status:** Initial 1080p120 baseline passed ([`docs/archive/second-display-perf-audit.md`](file:///G:/projects/Weylus/docs/archive/second-display-perf-audit.md)); 2.5K@90 unscaled mode-set verification remaining.
* **Pass Criteria (from `BUILD-SPEC.md`):**
  1. $\ge 90$ presented FPS measured client-side via `requestVideoFrameCallback` (`?perf=1`).
  2. p99 frame-interval $\le 13\text{ ms}$ (no stutter / frame spikes).
  3. Dropped-frame ratio $< 1\%$ (`getVideoPlaybackQuality()`).
  4. Sustained $\ge 10\text{ minutes}$ with no downward thermal drift.
* **Verification Command:**
  - Launch host with hardware acceleration and USB link.
  - Connect device and inspect live `?perf=1` HUD / CSV log in `<config>/weylus/metrics/`.

---

### 📌 Task 4: Release Signing & Build Script Automation
* **Goal:** Streamline release builds of the Tauri desktop app, root server binary, and Android APK.
* **Files to Touch:**
  - `desktop/package.json` / build scripts.
  - `.github/workflows/` (if configuring local/CI release automation).
* **Acceptance Criteria:**
  - `npm run tauri build` in `desktop/` cleanly outputs the signed installer bundle without manual intervention.

---

## 2. Consciously Deferred Open Questions (Per BUILD-SPEC §12)

These items are consciously deferred and should **NOT** be silently implemented without explicit user direction:

1. **Zero-Flash on Display Init:** Mode-sets blank physical displays briefly at the OS/GPU level. The cursor barrier ([`src/virtual_display/cursor_barrier.rs`](file:///G:/projects/Weylus/src/virtual_display/cursor_barrier.rs)) minimizes this by keeping the virtual display alive once initialized.
2. **Headless Mini-PC Scenario:** Using virtual display as the *sole* output on a headless Windows machine with no logged-in display session. Model supports it (`source: virtual-sole`), but runtime session viability is deferred.
3. **Native Android Rewrite:** `MainActivity.kt` WebView is the primary container. The fallback `NativeStreamActivity.kt` (`MediaCodec` + `SurfaceView`) is only to be pursued if the WebView fails the 4 pass criteria in Task 3.
4. **LAN Zero-Touch Authentication:** USB loopback has zero auth overhead; network access codes for LAN-only sessions remain manual.
5. **Pure-LAN Onboarding:** Manual APK download page for non-USB users (rare; deferred).
