# Idle perf mode hardware checks

Date: 2026-12-06
Build: `feat/idle-perf-mode` at `ba8cdf9`, release-signed, installed over shell 1.0.4
Device: OnePlus Pad (OPD2403), USB powered, 144 Hz panel (`modeId=7`)
Method: `adb logcat -s WeylusPerf`, input from `adb shell input tap`, battery saver from
`cmd power set-mode`, no Weylus server running. Checks are numbered as in ADR 0008.

## Results

| Check | `NativeStreamActivity` | `MainActivity` |
|---|---|---|
| 1. Untouched drops the pin | Pass: idle 20 s after start | Pass: idle 20 s after start |
| 2. Tap restores the pin | Pass: `sustained=true` 0.2 s after tap | Pass: 0.2 s after tap |
| 3. Pen-only drawing holds the pin | Not run | Not run |
| 4. Wake restores, then drops | Pass: drop 15 s after resume | Pass: drop 19 s after resume |
| 5. Saver on and off while idle | Pass: both `sustained=false` | Pass: both `sustained=false` |
| 6. No lag on first stroke after idle | Not run | Not run |
| 7. Idle draws less current unplugged | Not run | Not run |

## Notes

- Idle drops the panel from `refresh=144` to the system default (`modeId=0`).
- A secure lock screen keeps the activity paused after wake, so the pin stays dropped until you
  unlock. Unlocking resumes the activity and restarts the 15 s countdown.
- `input keyevent KEYCODE_SHIFT_LEFT` does not reach `onUserInteraction()`. To simulate
  interaction, use `input tap`.
- Checks 3, 6 and 7 need a pen, a live stream and an unplugged tablet. They still gate a release.
