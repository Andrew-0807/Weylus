# Battery Saver — Handoff

> **Status:** Feature built & functionally verified. Power A/B **incomplete**.
> **Paused:** 2026-09-15 · **Trigger to resume:** tablet unlocked (see B1).

## Goal

A friend runs the tablet client on an older phone that discharges while plugged in: the load
exceeds what the USB port supplies. Cut device-side power enough that the charger keeps up.

## What shipped

| # | Change | Where |
|---|---|---|
| C1 | **Battery Saver** client toggle: half resolution + 30 fps cap. Overrides the host-pushed profile — the device knows it is power limited, the host does not. | `ts/lib.ts:372,388`, `www/templates/index.html:137` |
| C2 | Android perf hints gated on the OS battery saver. Saver on → sustained-performance mode off, refresh-rate pin cleared (was pinning 144 Hz for the whole session). | `android/.../PerfMode.kt` (new) |
| C3 | Live toggle: `ACTION_POWER_SAVE_MODE_CHANGED` receiver → `window.weylus_set_battery_saver(bool)` into the WebView. Quick-settings toggles never resume the activity, so `onResume` alone goes stale. | `PerfMode.kt`, `MainActivity.kt` |
| C4 | `PerfMode` deduplicates the perf code the two activities each held a copy of. | `MainActivity.kt`, `NativeStreamActivity.kt` |
| C5 | versionCode 2→3 + `SHELL_VERSION_CODE` 2→3, so paired devices self-upgrade on next USB connect — no manual APK handoff. | `android/app/build.gradle.kts`, `src/transport/adb.rs` |
| C6 | Test pinning the gradle/Rust versionCode lockstep. Drift silently breaks C5, which is the only thing making the upgrade automatic. | `src/transport/adb.rs:374` |
| C7 | A/B power harness: A-B-A arms, `dumpsys battery` sampling, reuses `perf_animate.html` as the moving-content workload. | `scripts/measure_battery_ab.py` (new) |

Verified on OPD2403: saver toggled live, `modeId=7 refresh=144.0 / sustained=true` ↔
`modeId=0 refresh=0.0 / sustained=false`, stream 750x420 ↔ 374x210, reversing cleanly both ways.
`cargo test --lib` 35 pass, `cargo check --all-targets` and `npx tsc` clean.

## Preliminary power numbers (NOT the final answer)

Plugged, screen on, animation running. Positive = charger keeping up, negative = battery
covering the shortfall.

| saver | stream | battery current |
|---|---|---|
| off | 750x420 | **-60 mA** sustained |
| on | 374x210 | **-19 mA**, then flipping to **+13** |

Directionally strong — the saver moves the device from losing ground to breaking even, which is
exactly the friend's complaint. **But do not quote these.** They were taken at 750x420 because of
a test-rig bug (below), not a representative session. Expect a larger delta at real resolution.

## Blockers & open items

- **B1 — Tablet is locked.** `secure=true, deviceLocked=1, trustState=UNTRUSTED`. The app cannot
  hold the foreground, the screen will not stay on, and every reading measures the charger rather
  than the load. A secure keyguard cannot be cleared over adb. Needs a physical unlock, then the
  session can run unattended (`FLAG_KEEP_SCREEN_ON` holds the screen once the app is foreground).
- **B2 — Test-rig gotcha, already fixed but worth remembering.** `adb shell am start --es url
  http://…?w=2560&h=1440&fps=60` gets re-parsed by the *device's* shell, which eats `&` as a
  background operator and truncates the URL to `?w=2560`. `pc_managed` then never engages,
  adaptive quality stays on, and the stream collapses down the ladder to 750x420. Wrap the URL in
  inner single quotes: `--es url "'http://…'"`.
- **R1 — Picture quality in saver mode is unreviewed.** Half resolution + 30 fps is an arbitrary
  pick, chosen because it is the obvious big lever, not because it was looked at. It may be too
  aggressive to actually use, or not aggressive enough to matter. Needs eyes on it before it is
  handed to anyone. If half is too coarse, the same two lines take any factor.
- **R2 — Only the mirroring path was tested.** Every measurement so far mirrors the primary
  monitor. The second-display path (virtual display / MTT VDD) is untested with the saver on, and
  it is the more interesting case: the saver halves the *encode* resolution while `native_width/
  height/refresh` deliberately stay at native, so the Windows virtual display should hold its mode
  while only the stream shrinks. That interaction has never been exercised. The host logged
  `no MTT VDD virtual display attached` throughout, so the driver was not even in the picture.

## To resume

1. Unlock the tablet, leave it on the home screen.
2. `cargo build --release` (templates are compiled into the binary — a stale binary serves the old
   client with no Battery Saver box).
3. Start host, `adb reverse tcp:1701 tcp:1701`, launch the shell with the **quoted** URL per B2.
4. Confirm the host log shows a steady `2560x1440 -> 2560x1440` with no adaptive ladder.
5. `python scripts/measure_battery_ab.py --arm-minutes 5 --settle 45 --arms off,on,off` (~18 min).
   A-B-A because the device heats over a session and that drift must not be credited to the saver.
6. Repeat against the virtual display for R2.
