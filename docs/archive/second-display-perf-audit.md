# Second-display performance audit

> **Status:** **RUN 2026-08-16** on device `e15a843` (see "Results"). Harness works; the
> mode-switch "Open gap" is now confirmed real — the MTT VDD only advertises up to
> **2048×1152**, so every ≥QHD cell was *scaled*, not captured at native mode. True-native
> numbers exist only for 1080p. To get real QHD/4K, seed `vdd_settings.xml` + `RELOAD_DRIVER`
> first (see "Open gap"), then re-run.

## Results (2026-08-16, `e15a843`, host `hevc_nvenc`, 20–30 s/cell)

`native_fps` = frames actually presented on the tablet (HW HEVC decode → SurfaceView).
Two CSVs: `scripts/second_display_audit_results.csv` (full matrix) and
`scripts/second_display_audit_rerun.csv` (warm native-1080p re-measure).

| Mode | med | min | max | samples | valid? | verdict |
|------|----:|----:|----:|--------:|--------|---------|
| 1920×1080@60  | **59** | 31 | 59 | 19 | native (true) | ~hits 60 cap |
| 1920×1080@120 | **119** | 55 | 120 | 19 | native (true) | **PASS** (120 sustained) |
| 2560×1440@90  | 72–77 | 38 | 81 | 19–29 | scaled from 2048×1152 | partial (bar cell, unproven native) |
| 2560×1440@120 | 28 | 21 | 29 | 30 | scaled from 2048×1152 | FAIL |
| 3200×1440@90  | 27 | 18 | 29 | 30 | scaled from 2048×1152 | FAIL |
| 3840×2160@60  | 36 | 17 | 38 | 29 | scaled from 1920×1080 | FAIL |
| 3840×2160@90  | 37 | 16 | 38 | 29 | scaled from 1920×1080 | FAIL |
| 3840×2160@120 | 37 | 18 | 38 | 29 | scaled from 1920×1080 | FAIL |

**Read this correctly:**
- **Native 1080p is excellent** — the on-device HW decoder sustains a real **120 fps** at
  1920×1080, clearing the 90 bar with headroom. The `@60` cell just tracks its 60 cap.
- **Every QHD/4K row is scaled**, not native — the VDD wouldn't switch mode (`rc=0` snapped to
  2048×1152; 3200×1440 gave `rc=-2` = `DISP_CHANGE_BADMODE`). Those med values measure the
  *encode→decode pipeline at that output size fed by an up/downscaled small panel*, **not** a
  true native-mode second display. The **BUILD-SPEC D5 bar cell (2560×1440@90) is therefore
  unproven** — its scaled 72–77 med is a floor, not the native answer.
- **Cold-start caveat:** the first ~3 cells of a cold run log no `native_fps` (device pipeline
  warmup). Re-running them warm produced clean data. Prepend a throwaway warmup cell, or
  discard the first 2–3 rows of any cold run.
- **Harness note:** the virtual monitor is currently named `\\.\DISPLAY21` (was DISPLAY50), so
  pass `-VirtualName DISPLAY21`. Multi-element `-Matrix` must go through
  `pwsh -Command "& script -Matrix @('a','b')"` — `pwsh -File` binds only the first element.

**Next run, to answer QHD/4K for real:** seed the matrix modes into `vdd_settings.xml` and
`RELOAD_DRIVER` (or launch the host once per mode with `--virtual-display WxH@R` so
`ensure_resolution` advertises it), confirm `Screen.Bounds` actually changes, then re-run so
no row is flagged `scaled from`.

## Goal

Audit the **second (virtual) display** streaming path across **all resolutions** in the
matrix, measured through the **real on-device client** — the answer to "at 1080p / 1440p /
4K × 60/90/120 Hz, what FPS does the tablet actually present, and does it hold the
BUILD-SPEC 90 fps quality bar (D5)?"

## Why the existing benchmark is invalid ("the debug text thing")

`scripts/run_10_loop_benchmark.py` (banner: `KARPATHY AUTORESEARCH`) is **not** a valid
audit and must not be trusted:

1. **It captures the primary, not the second display.** It hardcodes
   `"capturable_id": 0`, which on Windows is the first `win_ctx` output = the **primary**
   monitor. It never touches the virtual display.
2. **It is not a real display.** It's a raw Python `socket` that WebSocket-handshakes,
   **counts bytes off the wire**, and computes "fps" from frame arrival deltas. Nothing is
   decoded or presented. Encoder frame-rate ≠ what a real decoder can render.
3. **It fabricates its conclusions.** It prints `"stability": "100% STABLE (0 drops)"` and
   `"0 drops, ultra-low latency, and no stutters!"` as **fixed strings, regardless of
   measured data**. Any "pass" it reports is hardcoded.

Separately, the `testsrc::TestCapturable` entries (synthetic patterns, appended only at
DEBUG log level in `src/capturable/mod.rs`) are another "debug thing" to avoid — the audit
captures the **real** `\\.\DISPLAY50` virtual monitor.

## Correct methodology

For each `WxH@fps` cell:

1. **Set the virtual display to that mode.** `\\.\DISPLAY50` (MTT VDD) is switched with
   `ChangeDisplaySettingsEx`. The mode must be advertised in
   `C:\VirtualDisplayDriver\vdd_settings.xml` first (Weylus' `idd_ipc::ensure_resolution`
   adds it + `RELOAD_DRIVER`; the driver ships modes up to 3840×2160).
2. **Put real motion on that display.** `scripts/perf_animate.html` (rAF-driven: 260 moving
   HSL balls + a moving timestamp) is launched fullscreen **on DISPLAY50** so the encoder
   sees continuous change — a static screen encodes to ~0 changed frames and gives
   meaningless fps.
3. **Stream that capturable to the real client.** Android `NativeStreamActivity`
   (HW `MediaCodec` decode → `SurfaceView`), the only path that can exceed the WebView's
   ~30 fps ceiling. It takes intent extras `--ei cap <index> --ei w --ei h --ei fps` and
   sends `Config{capturable_id, max_width, max_height, frame_rate, codec:"hevc"}`.
4. **Read real presented FPS.** `NativeStreamActivity` logs
   `native_fps=<presented> decoded=<rate> res=WxH` once/sec under logcat tag `WeylusPerf`
   (counts `releaseOutputBuffer(idx, render=true)` — actual presents).
5. **Report measured numbers only.** median / min / max native_fps, sample count, delivered
   res, host encoder. No hardcoded verdicts.

### Picking the virtual capturable index — do not guess

`capturable_id` indexes `win_ctx.get_outputs()` order, which is **not guaranteed** to match
`Screen.AllScreens` order. The harness resolves it at runtime: it opens a
`ClientWebSocket` to the running host, sends `"GetCapturableList"`, and finds the index
whose device name contains `DISPLAY50`. If it can't resolve, it aborts the cell rather than
silently falling back to `0` (= primary), which is exactly the bug above.

## Resolution matrix

| # | Mode | Purpose |
|---|------|---------|
| 1 | 1920×1080@60  | baseline |
| 2 | 1920×1080@120 | high refresh, low res |
| 3 | 2560×1440@60  | QHD baseline |
| 4 | 2560×1440@90  | **BUILD-SPEC quality bar (D5)** |
| 5 | 2560×1440@120 | QHD high refresh |
| 6 | 3200×1440@90  | ultrawide |
| 7 | 3840×2160@60  | 4K baseline |
| 8 | 3840×2160@90  | 4K high refresh |
| 9 | 3840×2160@120 | 4K max |

(4096×2560@144 from the Python script is dropped: above the MTT VDD 4K advertised ceiling and
above typical HEVC HW-encode limits — add back only after confirming the driver advertises it.)

**Pass criteria (per BUILD-SPEC D5):** median native_fps ≥ 90 at the quality-bar cell (#4)
and ideally at all ≤4K@90 cells. 60 ≤ med < 90 = partial; < 60 = fail.

## How to run

```powershell
# virtual display must be enabled (DISPLAY50 present). If not:
#   .\target\release\weylus.exe --virtual-display 2560x1440@90 --no-gui --auto-start ... (or via GUI)
pwsh -File scripts/perf_second_display.ps1 -Seconds 30
# subset:
pwsh -File scripts/perf_second_display.ps1 -Matrix 2560x1440@90,3840x2160@60 -Seconds 20
```

Output: per-cell median/min/max native_fps + a summary table, and
`scripts/second_display_audit_results.csv`. The virtual display's original mode is restored
on exit.

## Environment (verified 2026-08-16)

- Device: `e15a843` (adb at `E:\Apps\scoop\shims\adb.exe`).
- Host exe: `G:\projects\Weylus\target\release\weylus.exe` (built).
- Virtual display: `\\.\DISPLAY50` @ desktop offset **(2560, 1218)**, currently 1920×1080.
  (Primary `\\.\DISPLAY1` 2560×1440 @ (0,0); `\\.\DISPLAY2` 1920×1080.)
- Driver: **MTT VDD**, control pipe `\\.\pipe\MTTVirtualDisplayPipe`, settings
  `C:\VirtualDisplayDriver\vdd_settings.xml`. `idd_ipc.rs` already speaks this protocol
  (UTF-16LE `SETDISPLAYCOUNT`/`RELOAD_DRIVER`, no terminator).
- `nircmd` **not** installed → mode-switch uses the `ChangeDisplaySettingsEx` P/Invoke baked
  into the harness.
- Instrumentation: the host-side CSV metrics module is `#[cfg(feature="instrumentation")]`.
  The native path reports fps via logcat and does **not** need that feature; if you also want
  the host-side encode-time/bytes CSV, build with `--features instrumentation`.

## Open gap (the one unproven step)

`ChangeDisplaySettingsEx` actually switching **DISPLAY50's active mode** is not yet verified
live. Expected behavior:

- If the target mode is already advertised in `vdd_settings.xml`, the switch should apply and
  `Screen.Bounds` reflects the new size.
- If not advertised, the call returns non-zero (`DISP_CHANGE_BADMODE`). Fix: add the
  `<resolution>` to `vdd_settings.xml` and send `RELOAD_DRIVER` over the pipe (or launch the
  host once with `--virtual-display WxH@R`, which runs `ensure_resolution`), then retry.

The harness degrades safely: if the mode won't apply it proceeds at the current native mode,
streams with `max_width/height` = target (so the encoder scales), and **flags the row**
`scaled from <res>` so scaled results aren't mistaken for native-mode results. First real run
should watch for those flags and, if present, pre-seed all matrix modes into
`vdd_settings.xml` + `RELOAD_DRIVER` before the loop.

## Files

- `scripts/perf_second_display.ps1` — the audit harness (this doc's "How to run").
- `scripts/perf_animate.html` — motion source (reused from the native perf harness).
- `scripts/perf_native.ps1` — prior single-run native harness (primary display); this audit
  generalizes it to the virtual display across the matrix.
- `scripts/run_10_loop_benchmark.py` — **the invalid harness described above; do not cite.**
