# BUILD-SPEC: Weylus as a seamless, share-able tablet-as-display/drawing tool

> Product intention, hardened via `/build` (layers + grilling), 2026-08-15.
> Supersedes the *goals* framing in `docs/modernization-plan.md` (whose Phases 1–5 are
> already built). This spec is about **what the app should become next and why** — the
> intention the built code will now be judged against.
>
> Owner: @Andrew-0807 · Platforms: **Android + Windows** now, Linux later, **never iOS/macOS**.

---

## Open questions — READ FIRST, do not silently resolve

If you hit one of these while building, **STOP and ask** — do not invent an answer. Every
one of these was consciously deferred, not overlooked.

1. **Zero-flash on display init is NOT guaranteed.** Attaching a monitor triggers an OS-level
   desktop mode-set that briefly blanks outputs. We commit only to *minimizing* it (attach the
   virtual display **once at startup, keep it alive**, so a normal connect causes no topology
   change). "Literally zero flash, ever" may be physically impossible below the driver. If a
   build path promises zero-flash, it's lying — flag it.
2. **Headless mini-PC scenario is unsolved.** Virtual display as the *sole* output + whether the
   Tauri tray/panel even renders on a **headless Windows box with no logged-in display session**.
   The Profile model supports it (`source: virtual-sole`), but the runtime viability is unproven.
   Do not assume it works.
3. **Native Android client is a FALLBACK, not a plan.** Build it **only if** the WebView fails the
   measured pass criteria (below), and only for the **specific** failing metric. Do not start a
   native rewrite on a hunch. The trigger is a number, not a feeling.
4. **Security / access-code behavior in the zero-touch world is undecided.** Over USB loopback the
   risk is low; over LAN (friend's network) it still matters. Not yet designed — ask before
   assuming auth is on, off, or automatic.
5. **Pure-LAN-never-USB onboarding** has no auto-install path (APK is auto-pushed over USB). Such a
   user needs a manual APK download link. Rare; don't build a whole flow for it without asking.
6. **virtual-display-rs IPC wire format may drift.** `idd_ipc.rs` currently hand-encodes the JSON.
   If it breaks against a new driver release, depend on the `driver-ipc` crate directly.

---

## What we're building & why  (layers 1–4, compressed)

Weylus (this fork) turns an **Android tablet/phone into two things for a Windows PC**, co-equal in
priority:

- **A pressure-sensitive drawing surface** (the owner's use).
- **A true second display** (a friend's use) — extended desktop, *not* mirror.

The strategic pivot that shapes everything: the original Weylus USP was *"no app, works
everywhere."* This fork **inverts it** — a **native app, two platforms, tuned hard for quality**,
and explicitly **share-able to other people's machines** (not just a personal hack). That decision
("shareable") is load-bearing: it forces a signed driver, a real installer, and reliability on
hardware you've never seen.

**The feel — the whole point:** *invisible and seamless.* No flashing screens, no console
windows, no manual steps, no reconfiguring. The tool disappears; the result just appears. Plug in
→ it's already streaming, already in the role it was last in.

**Reliability means quality-consistency, not uptime.** The observed pain is *not* "it won't
connect" — it's "the picture is below what I want and inconsistent." So "extremely reliable" =
**hits the quality target every session, steadily**, not "the socket never drops."

**The quality target (the concrete bar):**
- Phone is **3200×1440, 20:9, 144 Hz**.
- Target: **~2560×1440 ("2K") @ 90 fps _constant_, letterboxed** (pillarbox bars on a 20:9 screen —
  the intended black borders).
- **"Constant" is the spec.** Steady 90 beats a peak-120 that dips. **120 fps is dropped as a goal.**
- Levers: swap to a driver with custom modes (below), **adaptive quality OFF on USB**, encoder
  retuned for the fat USB link (not lossy Wi-Fi).

---

## Conceptual model  (layer 5 — load-bearing)

### Profile — the core new object
A **Profile** is persisted **PC-side**, **keyed by adb device serial** — the single source of
truth. The Android shell is **dumb**: it opens whatever URL the PC hands it and holds only
phone-local prefs.

A Profile is **composable**, not a fixed role. Three orthogonal axes:

| Axis | Values | Meaning |
|---|---|---|
| **source** | `primary` \| `virtual` \| `virtual-sole` | mirror an existing monitor · extend onto a virtual monitor · virtual monitor is the box's *only* output (headless) |
| **input** | `none` \| `pointer` \| `stylus` | inject nothing · touch/mouse · pressure+tilt stylus |
| **video** | `{width, height, fps, letterbox}` | e.g. `2560×1440 @ 90, letterbox on` |

**"Drawing" and "Second Display" are just presets over these axes** — do not hard-code them as
the model:
- **Drawing** = `{ source: primary, input: stylus }`
- **Second Display** = `{ source: virtual, input: none }`
- **Mini-PC "second display + touch"** = `{ source: virtual-sole, input: pointer }` — falls out
  for free.

> Model history: `role` was originally one bundled field. Grilling exposed it as a **Shapeshifter**
> (it fused "what to show" and "what to inject", which are independent). The axes above are the fix.

### Other model notes
- **The web client must be told its role.** Today it's one-size. The PC passes the role in the URL
  (e.g. `?role=display`); `ts/lib.ts` branches — a passive **display** hides *all* input/drawing
  chrome and is just a video surface.
- **Device** = a known adb serial with a Profile. Unknown serials have no Profile yet (see flow).
- **Measurement schema** is its own transport-agnostic object: `{presented_fps, p99_frame_ms,
  dropped_ratio, e2e_latency_ms, ...}`. Defined independent of *how* frames arrive, so it works
  identically for the WebView path and a future native path. This schema is a reusable contract.

---

## Flows  (layer 6)

### The PC agent (this is a shift: a *service*, not a window)
- **Auto-starts on Windows login, minimized to the system tray.** The tray icon *is* the app; no
  window by default. (Installer sets the auto-start entry.)
- **Detection is event-driven** via `adb track-devices` (adb's push stream of device-state
  changes). **No "Refresh" button, ever.** A plug-in fires instantly.
- The **full control panel is on-demand** (right-click tray → Open). Start/Stop, access code,
  per-device Profiles, quality toggles live there — hidden until wanted.
- **No console windows** (`CREATE_NO_WINDOW` on every adb shell-out; already the pattern).

### Zero-touch connect — known device (happy path)
Plug in → `track-devices` fires → tray agent establishes `adb reverse tcp:<port>` → **auto-pushes
+ launches the Android shell** with the role-appropriate URL → device is streaming in its
remembered Profile. **Zero clicks.** If it was a Second Display last time, it comes back as a
Second Display.

### First contact — unknown device (empty state)
Unknown serial plugs in → agent **auto-connects anyway** (never a dead "nothing happened") →
**defaults to `Drawing`** (safe: streams existing primary, no virtual-display side-effect/flash) →
fires **one dismissible tray prompt: "New device `<name>` — [Drawing] [Second Display]".** The
choice is saved as the Profile and **never asked again.** Zero-touch for known devices, exactly
one touch the first time.

### Onboarding a friend (decision A made real)
1. Friend downloads **one Windows installer** (Tauri `.msi`/NSIS, from GitHub releases). It
   **bundles the signed virtual-display-rs driver** and **the APK**, and sets auto-start.
2. Friend runs it, plugs in their phone (USB debugging on — the one prerequisite).
3. Agent sees the device, **auto-`adb install`s** `com.weylus.shell` if `pm list packages` shows
   it's missing (one-time "allow install" prompt on the phone), then launches it streaming.

Net: **download one installer → run → plug in → it just works.**

### Virtual display lifecycle
- Created **once at agent startup** at the target mode (2560×1440@90), kept alive → connects cause
  no topology change (flash minimization, open question #1).
- Driven via `src/virtual_display/idd_ipc.rs` (named pipe to virtual-display-rs). **Parsec VDD is
  removed** — it had no mode API (fixed EDID), which was the pixelation ceiling.

### Failure / edge paths
- Page-load races server startup → shell retries with backoff (existing).
- WS drop → existing `ts/lib.ts` reconnect/backoff recovers.
- Unknown-device charging-only → still defaults to Drawing (no virtual-display side effect), prompt
  is dismissible.

---

## Surface notes  (layer 7)

- **One design language, three surfaces** (tablet browser, Android WebView shell, desktop panel):
  the existing **"Luminous Glass"** system (`DESIGN.md`) — frosted glass, single blue accent, Geist.
- **Desktop stack: Tauri + SolidJS + Tailwind + Vite.** Replaces FLTK (6 years old). This is a
  **rewrite of `gui.rs`'s UI layer**, wrapping the existing Rust core (capture/encode/websocket/adb/
  driver-IPC unchanged). Kills DESIGN.md's awkward FLTK carve-out (no glass, Helvetica not Geist) —
  the desktop panel finally shares the glass identity. Tauri's bundler also produces the installer
  we need anyway. **egui was rejected** (utilitarian look; bad at the animations/polish wanted).
- **Tablet/Android client stays vanilla TypeScript** (no framework, no bundler) — deliberately, to
  stay tiny, offline-capable, and off the latency-critical MSE video path. It shares **design
  tokens** (CSS variables / a Tailwind preset → the same values) with the desktop, so it *looks*
  identical without sharing code. Migrate it to Solid later **only** if maintaining two
  implementations actually hurts.
- **Android = WebView shell of the same client.** There is no separate Android UI to design;
  redesigning the web client redesigns Android. Only native chrome is the tiny back-button dialog.
- **Phone-local settings panel** (in the shell): LAN host:port, force-landscape/immersive,
  auto-open opt-in. It does **not** choose the session role — the PC owns that.

---

## Performance plan — measure before you rewrite  (the spine of "constant 90")

**Decision: WebView is the path; native is the fallback.** Climb this ladder cheapest-first; only
the last rung is expensive:

1. **Host wins (needed either way):** driver swap → 2560×1440@90 custom mode · adaptive quality
   **off on USB** · encoder retuned for the USB link.
2. **Shell game-mode flags (hours, still WebView):** on the shell Activity —
   `android:appCategory="game"`, `Window.setSustainedPerformanceMode(true)` (kills thermal drift),
   `preferredRefreshRate` / high-refresh request (drives the 144 Hz panel). This *is* the "treat it
   as a game / allocate resources" idea — it lands cheaply here.
3. **Measure** with the instrumentation module (below).
4. **Native `MediaCodec` + `SurfaceView` path — ONLY if** step-3 numbers fail, and only for the
   specific deficit. This is the sole rung that needs reimplementing the fMP4→NAL demux + input
   round-trip + reconnect natively (a **second `protocol.rs` implementation to keep in sync
   forever** — cheap to author, ongoing to maintain). Don't build it on assumption.

### Instrumentation module (green-lit, build this early)
- **Two-sided & correlated:** Rust host (capture fps, per-frame encode time, encoder queue depth,
  bytes/frame) + TS client (presented fps, dropped ratio, frame-time jitter, MSE buffer health),
  tied by frame id/timestamp. One-sided numbers can't locate the bottleneck.
- **Gated, zero-cost in release:** Rust behind a **Cargo feature** (compiles out); client behind a
  flag (`?perf=1` / build constant, no-ops in release).
- **Two outputs:** live **HUD** + recordable **JSON/CSV log** per run, so "change one variable,
  compare runs" is rigorous.
- **Transport-agnostic schema** so it also tunes/validates the native path if it ever exists.

### Pass criteria — the operational definition of "constant 90 fps"
WebView is "good enough, don't go native" **iff all four hold at 2560×1440**:
- **≥ 90 presented fps** (client-side `requestVideoFrameCallback`, not host encode fps),
- **p99 frame-interval ≤ ~13 ms** (no stutter — the "constant"),
- **dropped-frame ratio < 1%** (`getVideoPlaybackQuality()`),
- **sustained ≥ 10 min with no downward drift** (catches thermal throttling).

Fail *any one* → that metric names the cause and scopes the fix (drift → sustained-perf flag;
stuck-60 → refresh request; jitter → buffer tuning; **drops → native decode**). Only the drops
case forces the native rewrite.

---

## Decisions ledger (quick reference)

| # | Decision |
|---|---|
| D1 | Shareable to other machines (not just personal) → signed driver + installer + reliability on unknown HW |
| D2 | Co-equal jobs: Drawing + Second Display, generalized to composable Profiles |
| D3 | Feel = invisible/seamless/silent; PC is a tray-resident auto-start service |
| D4 | Drop Parsec VDD → bundle signed **virtual-display-rs**, drive via `idd_ipc.rs`; custom modes |
| D5 | Quality bar: **2560×1440 @ 90 fps constant, letterboxed**; adaptive OFF on USB; 120 dropped |
| D6 | Profile keyed by adb serial, PC-side; axes = source × input × video; roles are presets |
| D7 | Web client told role via URL; passive display hides input chrome |
| D8 | Detection via `adb track-devices` (no Refresh); unknown device → auto-connect + default Drawing + one-time prompt |
| D9 | Desktop = **Tauri + Solid + Tailwind** (rewrite `gui.rs` UI); egui rejected |
| D10 | Tablet client stays vanilla TS, shares design *tokens*; Android = WebView shell of same client |
| D11 | Native Android = fallback only; ladder = host tuning → shell game flags → measure → native |
| D12 | Instrumentation module: two-sided, gated, HUD+log, transport-agnostic schema |
| D13 | Onboarding = one Tauri installer (bundles driver + APK) + auto-`adb install` over USB; no Play Store |
| D14 | Input-to-virtual-display coordinate routing is in scope (mini-PC touch is real) |
