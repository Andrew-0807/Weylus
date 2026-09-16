# CONTEXT — Weylus Android Shell

A native Android app that hosts the existing Weylus tablet web client in a full-screen,
landscape WebView, instead of an ordinary mobile browser. It is a **shell**: it renders and
transports nothing itself — the UI, the H.264/MSE video, and the input round-trip are all the
same web client served by the desktop, unchanged.

## Glossary

- **Shell** — this Android app. A single `Activity` + `WebView`, no framework/UI libraries.
  Its job is the *container* (orientation, fullscreen, launch, address), never the *content*.
- **USB path** — connection over an `adb reverse` tunnel; the Shell loads
  `http://127.0.0.1:<web_port>`. Set up from the desktop control panel (existing Phase-3 code).
- **LAN path** — connection over Wi-Fi; the Shell loads `http://<host-ip>:<web_port>` from a
  user-entered, persisted address. Fallback for when USB isn't used.

## Decisions

- **Pure framework, minSdk 30, no androidx.** Uses `android.app.Activity`,
  `android.webkit.WebView`, and API-30 `WindowInsetsController` directly. No AppCompat/Material,
  no layout XML (WebView built in code). Rationale: personal tool for one modern device;
  back-compat and support libraries are dead weight. Recreate leaner-per-device later if needed.
- **No native video/input rewrite.** The WebView is the system Chromium with the same hardware
  H.264/MSE decode path as the browser; a native ExoPlayer/MediaCodec client would be large work
  for zero perceivable gain. (ADR pending.)
- **Game-mode performance flags (BUILD-SPEC rung 2 / D11).** The Shell hints the OS to treat the
  stream like a game: `android:appCategory="game"` on `<application>`, plus in `MainActivity` a
  `window.setSustainedPerformanceMode(true)` (kills thermal drift) and a `requestHighRefreshRate()`
  helper that pins the display to the current resolution's highest-refresh mode (drives the 144 Hz
  panel) via `preferredDisplayModeId` with a `preferredRefreshRate` fallback. `setupPerformanceMode`
  runs in `onCreate`; it also runs in `onResume` to survive config/topology changes. All
  display-mode access is try/catch-guarded — a perf hint never crashes the app.
- **Battery saver gates the perf hints (`PerfMode.kt`).** Both activities share one `PerfMode`
  object instead of holding duplicate copies. When `PowerManager.isPowerSaveMode` is on it drops
  sustained-performance mode and clears the refresh-rate pin (`preferredDisplayModeId = 0`), so a
  phone that cannot out-charge its own draw stops running the panel and compositor at 144 Hz for a
  stream capped far below that. A runtime `ACTION_POWER_SAVE_MODE_CHANGED` receiver applies it
  live — quick-settings toggles never resume the activity, so `onResume` alone would go stale.
  The same receiver calls `window.weylus_set_battery_saver(bool)` in the WebView (defined in
  `ts/lib.ts`), which ticks the client's **Battery Saver** box: half resolution, 30 fps cap. One
  OS switch drives panel, compositor and stream together.
- **Host-injected URL + auto-launch on USB connect.** The desktop launches the Shell via
  `adb … am start -n com.weylus.shell/.MainActivity --es url http://127.0.0.1:<web_port>` right
  after the reverse tunnel comes up, so the USB path needs no in-app config and shows no
  browser-vs-app chooser. The Shell stores an address only for the LAN path. The existing browser
  "Open on device" button stays as a fallback.

See `docs/android-shell-plan.md` for the full implementation plan, file layout, and build steps.
