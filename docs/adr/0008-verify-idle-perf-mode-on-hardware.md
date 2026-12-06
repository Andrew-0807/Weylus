# 0008: Verify idle perf mode on hardware before release

Date: 2026-12-06

## Context

ADR 0007 merged to `master` after a clean `gradlew :app:compileDebugKotlin`, with no on-device
run. The Android project has no test setup, so every check below is manual. To follow a check,
watch the PerfMode log with `adb logcat -s WeylusPerf`.

## Decision

A release APK that contains `IdleWatcher` does not ship until each check passes in both clients,
`MainActivity` (WebView) and `NativeStreamActivity`:

1. Leave the tablet untouched. The log shows `idle=true sustained=false` 15 to 20 s later.
2. Touch once while idle. The log shows `idle=false sustained=true` right away.
3. Draw with the pen only. The pin holds for as long as the pen touches the screen.
4. Sleep the tablet while idle, then wake it without touching it. The log shows
   `sustained=true` on resume and `sustained=false` 15 to 20 s later.
5. While idle, turn the battery saver on and then off from the shade. Both log lines show
   `sustained=false`.
6. Touch after idle while streaming. The first stroke shows no visible lag or dropped frames
   while the refresh rate switches back.
7. Unplug the tablet and run `python scripts/measure_idle_ab.py --arm-minutes 5`. The idle arm
   draws less current than both active arms. A run on a charger does not count.

## Consequences

- `master` carries unverified behavior until checks 1 to 7 pass. To mark them passed, add the
  date and results to `docs/reports/`.
- If check 6 fails, the 15 s timeout or the refresh-rate drop needs revisiting in a new ADR.
- `scripts/measure_idle_ab.py` hardcodes `G:\projects\Weylus\scripts\perf_animate.html`, so
  check 7 runs only on this machine.
