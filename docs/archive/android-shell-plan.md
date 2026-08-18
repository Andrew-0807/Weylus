# Weylus Android Shell — Implementation Plan

> Status: planned
> Owner: @Andrew-0807
> Last updated: 2026-08-14
> Related: `docs/modernization-plan.md` (Phase 3 USB/adb), `android/CONTEXT.md`

A minimal, CLI-buildable (Gradle wrapper, **no Android Studio**) Android app that hosts the
existing Weylus tablet web client in a full-screen, landscape **WebView** instead of a mobile
browser. It is a **shell**: it renders and transports nothing itself — the UI, the H.264/MSE
video, and the input round-trip are the same web client the desktop already serves, unchanged.

Goals, in priority order the user set: **peak performance, connection stability, low latency**,
then the ergonomics (force landscape, immersive fullscreen, auto-open on USB, easy address).

---

## 1. Why a shell, not a native client

The browser path is *already* hardware-accelerated: the tablet client plays a fragmented-MP4
H.264 stream via Media Source Extensions, decoded by the device's Chromium/MediaCodec. Android's
`WebView` is that same system Chromium — **identical decode path, identical latency**. A native
ExoPlayer/MediaCodec + WebSocket rewrite would be weeks of work for zero perceivable gain and a
second protocol implementation to keep in sync with `protocol.rs`. So the shell reuses the web
client verbatim and only owns the *container*: window, orientation, launch, address.

The performance/latency/stability wins the user wants come from **configuration**, not a rewrite:
- Turn **off Adaptive Quality** (existing `#adaptive_quality` toggle) for a fixed full-res stream.
  Over USB the link is loopback-fast, so it never needs to downscale anyway.
- Keep the screen awake and the video auto-playing (WebView flags below).
- Let the in-page JS (`ts/lib.ts`, Phase-4 auto-reconnect + backoff) handle WebSocket recovery;
  the shell only re-loads the *page* if the initial load races the server coming up.

## 2. Decisions locked

| # | Decision | Rationale |
|---|----------|-----------|
| D1 | Pure framework, **minSdk 30**, **no androidx** | `WindowInsetsController` (immersive) is API 30; personal single-device tool → back-compat is dead weight. Tiny APK, no dependency tree. |
| D2 | **No native video/input** — reuse the web client in a WebView | Same HW decode as the browser; avoids a duplicate protocol impl. (ADR-0001.) |
| D3 | **Host-injected URL + auto-launch on USB connect** | Reuses verified Phase-3 adb path; zero typing, no chooser. See §5. |
| D4 | Keep the existing browser **"Open on device"** button | Fallback when the shell isn't installed. |
| D5 | Gradle **wrapper** CLI build, debug-signed APK, sideload via `adb install` | No Android Studio; release signing deferred until distribution matters. |
| D6 | `compileSdk`/`targetSdk` **34**, build-tools **35.0.0** | Both present in the local SDK; 34 is the safe stable target. |

## 3. File layout (new `android/` sub-project)

Sibling to `driver/` — its own Gradle build, **not** in the cargo workspace.

```
android/
├── CONTEXT.md                       # glossary + decisions (exists)
├── settings.gradle.kts
├── gradle.properties                # org.gradle.jvmargs; JDK pin if needed (§7 risk)
├── gradlew / gradlew.bat
├── gradle/wrapper/…                 # pinned Gradle version
├── local.properties                 # sdk.dir=…  (gitignored, machine-specific)
├── .gitignore                       # /build, /.gradle, local.properties, *.apk
└── app/
    ├── build.gradle.kts             # applicationId com.weylus.shell, sdk 30/34/34
    └── src/main/
        ├── AndroidManifest.xml
        └── kotlin/com/weylus/shell/MainActivity.kt   # the whole app
```

No layout XML, no resources beyond a launcher icon and `strings`/`themes` minimum. WebView is
constructed in code.

## 4. The app — `MainActivity.kt` behavior

**Manifest** (`AndroidManifest.xml`):
- `<uses-permission android:name="android.permission.INTERNET"/>`
- `application android:usesCleartextTraffic="true"` — video is plain **http://** (loopback + LAN),
  required on API 28+. `android:hardwareAccelerated="true"` (default, stated for clarity).
- Single `activity` `.MainActivity`, `exported="true"`, LAUNCHER intent-filter,
  `android:screenOrientation="sensorLandscape"` (**forced landscape**, flips both ways up),
  `android:configChanges="orientation|screenSize|keyboardHidden"` so rotation/resize never
  restarts the WebView (kills the stream reload), and
  `android:launchMode="singleTask"` so re-launch from the panel reuses the running activity.

**On create:**
1. **Immersive fullscreen** (hide status + nav): `window.setDecorFitsSystemWindows(false)`;
   `insetsController.hide(statusBars()|navigationBars())`;
   `systemBarsBehavior = BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE` (bars peek on edge-swipe, re-hide).
   `layoutInDisplayCutoutMode = LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES` so video fills past a
   notch. `FLAG_KEEP_SCREEN_ON` so the display never sleeps mid-session.
2. **Build the WebView** and set it as content view. Settings tuned for the stream:
   - `javaScriptEnabled = true`, `domStorageEnabled = true`
   - `mediaPlaybackRequiresUserGesture = false` — **critical**: MSE video must autoplay with no tap.
   - `cacheMode = LOAD_NO_CACHE` (assets are tiny and change per build; avoid stale UI).
   - `isLongClickable = false` + swallow long-press — kills the text-selection magnifier that
     would otherwise interrupt stylus/drawing.
   - `WebView.setWebContentsDebuggingEnabled(true)` (dev; lets `chrome://inspect` attach over USB).
3. **Resolve the address** (see §5) and `webView.loadUrl(target)`.

**WebViewClient — page-load stability (not WS; the JS owns that):**
- `onReceivedError` / `onReceivedHttpError` for the *main frame* → schedule a reload with
  exponential backoff (e.g. 500 ms → 5 s cap). Covers "app launched a beat before the server /
  tunnel was ready." Once the page loads, `ts/lib.ts` Phase-4 logic reconnects the WebSocket.

**Back button:** if `webView.canGoBack()` → `goBack()`; else show a tiny `AlertDialog`:
**Reconnect** (reload) · **Change address** (§5 dialog) · **Exit**. This is the only chrome — it
keeps the LAN address editable and a manual reconnect reachable without cluttering the canvas.

## 5. Connection model — USB vs LAN

- **USB path (auto):** the desktop launches the shell with the URL as an intent extra, so the
  shell needs no stored config for USB. On create: `intent.getStringExtra("url")` → if present,
  load it.
- **LAN path (manual):** launched from the app icon (no extra) → load the `host:port` saved in
  `SharedPreferences`. If none saved (or the load errors and there's no history), pop an
  `AlertDialog` with a single `EditText` (`host:port`, default `192.168.x.x:1701`), persist it,
  load. Re-editable anytime via the back-button dialog.

## 6. Host-side (Rust) changes — small, additive

`src/transport/adb.rs` — add next to `open_url()`:
```rust
/// Launch the Weylus Android shell directly, injecting the loopback URL.
/// `am start -n <pkg>/.MainActivity -a VIEW --es url <url>`
pub fn open_app(serial: &str, url: &str) -> io::Result<()> { … }
```
Same `adb_command()` + `check_status()` + "Error:"-in-stdout guard as `open_url()`. Package/
activity are constants (`com.weylus.shell/.MainActivity`). If the shell isn't installed, `am`
prints `Error:` → return `Err`, caller logs a warning (no crash), USB browsing still works.

`src/gui.rs` — in the **Connect USB** callback, after `ReverseTunnel::establish` succeeds, call
`adb::open_app(serial, "http://127.0.0.1:<web_port>")` and log-and-ignore any error (shell not
installed → user can still use the browser button). This is the "auto-open on USB." No new config
field; auto-launch is the whole point of the feature. The existing browser **"Open on device"**
button (D4) stays as-is.

## 7. Build & install (CLI, no Android Studio)

```pwsh
# one-time: point Gradle at the SDK
"sdk.dir=E:\\Apps\\scoop\\apps\\android-clt\\current" | Set-Content android\local.properties

cd android
.\gradlew.bat assembleDebug          # -> app/build/outputs/apk/debug/app-debug.apk
adb install -r app\build\outputs\apk\debug\app-debug.apk
```

Debug build is debug-signed (auto keystore) and sideload-installable — fine for personal use.

**Risk — JDK 26.** The box has Temurin 26; the Android Gradle Plugin may not yet accept a JDK
that new. Mitigation, in order: (a) pin a recent AGP + matching Gradle wrapper that supports
JDK 26; (b) if it still rejects, install a JDK 21 and set `org.gradle.java.home` in
`android/gradle.properties` (Gradle can run on 21 while the app still targets SDK 34). Resolve at
first `assembleDebug`.

## 8. Definition of done

- `android/gradlew assembleDebug` produces an installable APK on this box (JDK risk resolved).
- Installed shell: launches **landscape, fully immersive** (no status/nav bars), screen stays on.
- **USB:** plug in → **Connect USB** in the panel → tunnel up → shell **auto-launches** already
  streaming `http://127.0.0.1:<web_port>`, no typing, no chooser.
- **LAN:** launch from icon → loads saved address (or prompts once), streams over Wi-Fi.
- Video **autoplays** with no tap; Adaptive Quality off → no resolution drops on a healthy link.
- Page-load races recover (backoff reload); WS drops recover via existing `ts/lib.ts` logic.
- No regression to the existing browser "Open on device" path.

## 9. Open items / deferred

- **Release signing** — deferred (D5); add a keystore + `signingConfigs` only if distributing.
- **Stylus pressure/tilt over WebView** — should pass through as PointerEvents same as the
  browser; verify on hardware, it's not guaranteed to differ but worth a check.
- **True zero-click plug detection on the Android side** — deliberately not done; the panel's
  Connect-USB callback is the reliable trigger. Revisit only if a no-panel workflow is wanted.
- **Auto-launch as a config toggle** — skipped (YAGNI); it's the point of the feature. Add a
  `config.rs` bool only if it ever becomes unwanted.
