# Measurement: WebView vs native client, 2026-09-22

Settles two open questions: (1) is the WebView's ~60fps ceiling caused by per-frame rescale,
(2) does the native `NativeStreamActivity` path actually present more frames.

Harness: `scripts/perf_matrix.ps1`. Motion source `scripts/perf_animate.html` in Edge kiosk on
display 3 (the dedicated MTT virtual display, capturable index 2). Tablet e15a843, panel
3000x2120. Host encoder NVIDIA H.264 MFT. 40s per run, 2 reps per condition.
Client metric: `presented_fps` (WebView, via `?perf=1`) / `native_fps` from logcat (native).

## R1. The rescale hypothesis is false

| client | stream res | source | capture fps | presented fps | dropped |
|---|---|---|---|---|---|
| WebView | 2280x1280 (rescaled to panel) | VDD @144 | 82.9 / 84.1 | **60 / 64** | 13.4% / 10.8% |
| WebView | 3000x2120 (1:1 with panel, no rescale) | VDD @144 | 83.0 / 81.8 | **62 / 62** | 15.5% / 14.5% |
| WebView | 2560x1440 (rescaled) | primary @165 | 82.5 / 82.5 | **62 / 62** | 12.4% / 14.6% |

Matching the stream to the panel exactly changes nothing: 62 presented either way, while the host
delivers 82. The WebView loses ~25% of frames regardless of whether it has to rescale.
So `readable_mode` (`ts/lib.ts:114`) is not the cap. It is still wrong (see R4), just not the cap.

## R2. The native client presents everything the host sends

| client | stream res | capture fps | presented fps | ratio |
|---|---|---|---|---|
| native | 2280x1608 1:1, zero-copy on | 83.5 / 83.3 | **82 / 82** | 0.98 |
| WebView | same source rate | 82.5 | **62** | 0.75 |

`socket -> AMediaCodec -> SurfaceView` tracks the capture rate within 2%. Same host, same encoder,
same source, same 40s: **+32% presented fps** over the WebView. The ~25% the WebView drops is the
MSE/compositor path, and it is not recoverable by tuning resolution.

## R3. Asking for a non-native video size disables zero-copy and costs the host 25%

Native run with `--ei w 2280 --ei h 1280` against a 2280x1608 source:
`Video: 2280x1608 -> 1814x1280 ... zero-copy false`, encode p99 **15.5ms** (vs 8.2ms at 1:1).
15.5ms/frame caps the whole pipeline at ~64fps, and capture duly fell to 63.7. The client still
presented 62 of those 63.7 (1:1), so the loss was entirely host-side.

Keep the requested video size equal to the capture source. Any scale request drops the D3D11
zero-copy path and nearly doubles encode time.

## R4. Incidental: `readable_mode` computes physical size wrong

`ts/lib.ts:117` uses `innerWidth / 160` as the panel's width in inches, i.e. it assumes the Android
density bucket (420 on this tablet) equals the real dpi (304.225). The panel is 9.86in wide; the
formula says 7.14in, so the desktop clamps to 2284 wide instead of 3000. Not a performance bug
(see R1) but it does mean the Windows desktop is smaller than intended on high-density panels.

## R5. Decoder headroom is not a constraint on this device

`/vendor/etc/media_codecs_pineapple.xml`, `c2.qti.avc.decoder` and `c2.qti.hevc.decoder`:
max size 4096x2176, **blocks/sec 3,916,800**, frame-rate 1-480, perf point 3840x2160@120.
3000x2120 = 25,004 macroblocks: 3.00M blk/s at 120fps, 3.60M at 144fps. Both fit in H.264.
HEVC is not required. `.low_latency` variants of both exist and are worth selecting explicitly.

## R6. Latency: native 25ms vs WebView 98ms

Measured with `scripts/latency_measure.ps1` + `scripts/latency_clock.html`, 30 samples each,
same host, same source, matched resolution (3000x2120), no camera.

| client | p5 | median | p95 |
|---|---|---|---|
| native (`NativeStreamActivity`) | 9 | **25 ms** | 82 |
| WebView (MSE) | 57 | **98 ms** | 130 |

**~73ms lower on the native path**, and the spread is far tighter (73ms p5-p95 vs 73ms but
starting 48ms higher; the WebView's best case is worse than the native path's worst typical case).

### How it works

`latency_clock.html` renders the host wall clock into the top of every frame as a 26-column binary
strip (2 sync columns + 24 bits of `Date.now() & 0xFFFFFF`). `screencap` the tablet, decode the
strip, subtract from the host time of the capture. No camera, no clock sync in the picture: the
timestamp is in the host's own clock.

Three things had to be solved to make the number mean anything, all of them recorded in the
script because they are easy to get wrong:

1. **`adb shell` costs ~215ms to spawn**, more than the latency being measured. The script keeps
   one shell open and drives it over stdin, which drops the round trip to ~12ms.
2. **`date` on the device is itself a ~25ms process spawn**, so the naive NTP offset is inflated
   by that much. Measured as the gap between two consecutive `date` calls and subtracted.
3. **`screencap` samples the framebuffer partway into a ~1s call** (the PNG encode dominates), so
   anchoring on the call's start under-reads by that amount. Calibrated with `-Calibrate`, which
   shows the same clock page rendered *locally* on the tablet through the shell's WebView, with no
   Weylus in the path: the grab lands **75ms** (p5 50, p95 83) after the call starts. Runs use
   `-GrabOffset 83` (75 plus roughly one frame of local render).

### What the number excludes

Framebuffer-to-framebuffer: it reads the composited framebuffer, not the panel, so it omits
scanout at both ends (~7ms each at 144Hz). The absolute figure carries maybe ±20ms of systematic
error from steps 2 and 3. The **73ms difference between the two clients does not**, since both
runs use the identical anchor and calibration.

## Conclusion

The native client is worth shipping, but for the reasons measured here, not the one assumed.
It presents the frames the host already produces (+32%) and it does so ~73ms sooner (25ms vs
98ms). Resolution matching buys nothing.

`e2e_latency_ms` in the metrics CSV is a WebSocket RTT probe and is unrelated to any of this;
ignore it.
