# Settings Unification, PC→Client Sync & Release Build — Session Record

> **Status:** LANDED (implemented, typechecked, release bundle produced).
> **Date:** 2026-08-16
> **Companion Documents:** [`/BUILD-SPEC.md`](../../BUILD-SPEC.md), [`docs/archive/COMPLETED_CHANGES.md`](COMPLETED_CHANGES.md)

This record documents a strict settings audit across the three surfaces (desktop
Tauri panel · web client shown in the Android WebView · Android native shell),
the de-duplication and sync fixes that followed, the two dead-control removals,
and the APK + release-bundle build that shipped them.

---

## 1. The problem (audit)

The user reported: *"changing a setting in Windows doesn't get reflected in the
Android settings,"* plus a general request to make the desktop and Android
settings match, remove useless ones, and reduce ambiguity. The audit found three
distinct classes of problem.

### 1a. The desktop app duplicated its OWN settings
`App.tsx` (main panel body) and `SettingsSheet.tsx` (the gear overlay) both
rendered the same wells:

| Control | In `App.tsx` body | In `SettingsSheet` |
|---|---|---|
| Access code | ✅ | ✅ |
| USB link / Adaptive / Target | ✅ | ✅ |
| Start minimized | ✅ | ✅ |
| Virtual monitor toggle | ✅ | ✅ |

Worse, `SettingsSheet` held its **own** `startMin` signal separate from `App`'s,
so toggling "Start minimized" in one view didn't update the other until reload —
the same class of desync the user reported, but *inside* the desktop app.

### 1b. Root cause of "a Windows change doesn't reach Android"
Every shell launch routes through `shell_url()`
([`src/transport/watcher.rs`](../../src/transport/watcher.rs)). It appended
**only** `?role=` and `?capturable=`. The per-device Profile's `video`
(width/height/fps/letterbox), the `input` axis, and quality flags never reached
the client. The web client ([`ts/lib.ts`](../../ts/lib.ts)) read its
resolution/fps/input/adaptive from its **own localStorage** and its own sliders —
so the desktop ProfileEditor and the client were disconnected by design-omission.
`?link=usb` was even *read* by the client but `shell_url` never emitted it, so the
desktop "USB link" toggle was dead on the wire.

### 1c. Web-client controls that were dead or now PC-owned
- **"Refresh" button** — directly violated BUILD-SPEC **D8** ("No Refresh button,
  ever"). The capturable list already refreshes on every (re)connect
  (`onopen` sends `GetCapturableList`).
- **"Enable uinput"** (`uinput_support`) — a Linux-only concept; this fork is
  Windows + Android. Dead here (`web.rs` sets `uinput_enabled = cfg!(linux)`).
- **Window/Display select, Max-Resolution & Frame-Rate sliders, Force 16:9,
  Mouse/Stylus/Touch** — all now owned by the per-device Profile on the PC.
  Redundant/ambiguous on a PC-driven shell (two masters, neither wins).

---

## 2. Decisions taken (confirmed with the user)

1. **Desktop layout:** panel = status only; the gear **Settings sheet owns all
   configuration**. (Panel keeps Server, Devices + Profile, first-contact.)
2. **Client controls when PC-driven:** the **PC values win** and the now-redundant
   controls are **hidden**. A standalone LAN browser (no URL params) keeps them
   editable — nothing regresses.
3. **Dead controls:** remove **Refresh** (D8 violation) and **uinput** (Linux-only)
   this pass.

---

## 3. Changes by file

### `src/transport/watcher.rs` — the sync fix (root cause)
`shell_url()` now carries the Profile's video + input axes so the client applies
the Profile instead of its own controls — a single, PC-side source of truth:

```
http://127.0.0.1:<port>/?role=<role>&w=<width>&h=<height>&fps=<fps>&input=<none|pointer|stylus>[&capturable=<hint>]
```

`Input` was added to the `use crate::profile::{…}` import. The added query params
are inert on the WS path (the server ignores unknown query params) and carry
through `lib.ts`'s verbatim `window.location.search` forwarding.

### `ts/lib.ts` — the client honors the PC, hides redundant controls
- New globals `pc_managed`, `forced_w`, `forced_h`.
- In the `Settings` constructor: when `?w` & `?h` are present it enters
  **managed mode** — applies the absolute resolution, pins quality steady
  (`usb_link = true`, adaptive off, per D5), maps `?input=` onto the
  Mouse/Stylus/Touch checkboxes, and hides every `.server-owned` control
  (`el.classList.add("hide")`).
- `send_server_config()` uses `forced_w/forced_h` (absolute) over the local
  scale slider when managed.
- Removed the now-dead wiring for the deleted `#refresh` button and
  `uinput_support` checkbox (`send_server_config` sends only `capture_cursor`).
- Consolidated the constructor's `URLSearchParams` into one shared `params`.

### `www/templates/index.html` — mark server-owned, delete dead controls
- Added class `server-owned` to: Display Capture `<section>`, Adaptive Quality
  row, Force 16:9 row, the Advanced `<details>` (res/fps sliders), and the
  Mouse/Stylus/Touch rows. (`.hide` on any of these hides them in managed mode —
  the existing `.hide:not(#settings)` rule already covers section/label/details.)
- **Removed** the Refresh button and the Enable-uinput toggle row.

### `desktop/src/App.tsx` — panel = status only
- Removed the duplicated Access, Quality, Startup, and Virtual-display wells from
  the body (they live solely in the Settings sheet now).
- Removed the dead `startMin` signal and now-unused imports
  (`setAccessCode`, `setVirtualDisplay`, `getStartMinimized`, `setStartMinimized`,
  `Toggle`). Panel body keeps Server, Devices, ProfileEditor, first-contact.

### `desktop/src/components/SettingsSheet.tsx` — one home for resolution/fps
- Removed the read-only "Target 2560×1440 @ 90" echo from the Quality well; it
  duplicated (and could silently disagree with) the per-device ProfileEditor,
  which is the single home for the video axis.

---

## 4. Input-axis mapping (PC Profile → client checkboxes)

| `?input=` | Mouse | Touch | Stylus (pen) |
|---|---|---|---|
| `none`    | off | off | off |
| `pointer` | on  | on  | off |
| `stylus`  | on  | on  | on  |

`role=display` (input=none) additionally activates `body.role-display`, hiding all
input chrome and attaching no listeners (existing D7 behavior).

---

## 5. Deliberately NOT changed (scope)

- **`usb_link` global plumbing:** not threaded from `config.rs` through the
  watcher as a separate `?link=`. Managed mode pins adaptive off client-side
  (equivalent effect); the server-side encoder tuning still reads
  `config.usb_link` (`weylus.rs`).
- **Client Name / Device Identity section:** Linux-uinput-only and already hidden
  on Windows via the `uinput_enabled` template gate — left intact (Linux is
  "later" per BUILD-SPEC).
- **`Profile.video.letterbox` vs client `force_169`:** kept `force_169`
  client-local (hidden when managed). The client letterboxes by default in
  `get_video_render_rect()`; the two concepts were not conflated.
- **Android native shell (`MainActivity.kt`):** has no product settings, only the
  address/reconnect dialog — correctly "dumb" per the model; nothing to trim.

---

## 6. Build & release (same session)

- **APK:** `android/gradlew.bat assembleRelease` → `app-release.apk` (3.0 MB,
  **debug-signed** — no `android/keystore.properties` configured; the release
  buildType falls back to the debug keystore per `android/app/build.gradle.kts`).
- **Install:** `adb -s e15a843 install -r …` → Success.
- **Setup staged into desktop:** copied the fresh APK to
  `desktop/src-tauri/resources/weylus-shell.apk`. The MTT VDD driver was already
  present in `resources/driver/`, so the Tauri installer bundles both; the
  Settings sheet installs them in-app (APK over adb, driver via pnputil) per D13.
- **Release bundle:** built with `npm --prefix desktop run tauri build` (MSVC env
  loaded from `vcvars64.bat`; `deps/dist_windows` already present so ffmpeg was
  **not** rebuilt; `www/static/lib.js` pre-emitted so `build.rs` skipped its
  `bash -c tsc` step). Core linked cleanly (one dead-code warning), ~2m37s.
  Produced under the **workspace root** `target/` (the desktop crate depends on
  `weylus = { path = "../.." }` and shares the root target dir):
  - `target/release/bundle/msi/Weylus_0.1.0_x64_en-US.msi` (15.2 MB)
  - `target/release/bundle/nsis/Weylus_0.1.0_x64-setup.exe` (11.2 MB)

**NOTE — `scripts/build_release.ps1` is stale in two ways** and was intentionally
*not* used wholesale:
1. Its driver step (2) re-downloads **virtual-display-rs** into `resources/driver/`,
   which would pollute the **MTT VDD** driver that is the current direction.
2. It looks for installers under `desktop/src-tauri/target/…`, but the shared
   workspace target puts them under the repo-root `target/…`.

---

## 7. Follow-ups

- Configure `android/keystore.properties` for a **release-signed** APK before any
  shareable installer (currently debug-signed).
- Bump the installer version from `0.1.0` (`desktop/src-tauri/Cargo.toml`) before
  an actual release (see the `/release` flow).
- Fix or retire `scripts/build_release.ps1` (driver-clobber + wrong bundle path).
