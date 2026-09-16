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

### ✅ Task 2: Readable Virtual-Display Mode + Snapping Filter (DONE 2026-09-15, pending hardware test)
* **Goal:** (a) stop raw viewports (e.g. `2700×1907`) polluting `vdd_settings.xml`; (b) make the desktop **readable on a small/old phone** (S5/S9 class), not just pixel-exact.
* **Built:**
  - `ts/lib.ts::readable_mode()` — the virtual-display mode is derived from the panel's **physical size** (`innerWidth/160` ≈ inches) at **320 px/inch**, floored at 1280 wide, capped at the panel's real pixels. 320 is calibrated on the 11" 3.2K tablet at native, so tablets are unchanged while phones shrink to a readable desktop.
  - `#ui_size` "Desktop Size" selector (`www/templates/index.html`): Auto / Larger (1.5×) / Largest (2×) / Native pixels — the per-eyesight calibration knob, persisted in localStorage.
  - `src/virtual_display/mod.rs::snap_mode()` — called inside `set_mode`, so **every** client (web, native Kotlin, CLI) gets dimensions snapped to multiples of 8 and clamped to 640…4096 × 480…2160. Unit-tested.
  - `NativeStreamActivity.kt` — same physical-size rule via `densityDpi`; also lowers its encode/decode request.
* **Expected modes:** S5 (1920×1080, 4.0" wide) → `1280×720`; S9 (2960×1440, 4.6") → ~`1472×712`; 11" tablet → unchanged native `3200×1440`.
* **Aspect is not snapped to a mode table** (that would letterbox ultrawide panels); `Force 16:9` remains the explicit opt-in.
* **Remaining:** confirm on real hardware that the phone-sized desktop is legible and `vdd_settings.xml` stays clean.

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
