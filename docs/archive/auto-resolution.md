# Auto-resolution & auto-FPS

> **Status:** **P1 + P2 BUILT & VERIFIED 2026-08-16.** Manual resolution/FPS sliders replaced with
> device-native auto-detect (P1, client) and the Windows virtual display is driven to the client's
> native mode over the wire (P2, host+driver). Part of Weylus — see `/BUILD-SPEC.md`,
> `docs/virtual-display-driver.md`, `docs/second-display-perf-audit.md`.
>
> **Verified:** P1 — the tablet WebView shows the Advanced disclosure + Force-16:9 toggle,
> sliders demoted (screenshot `p1_settings_b.png`). P2 — a `Config{native_width:3200,
> native_height:1440, native_refresh:90}` over the real WebSocket switched `\\.\DISPLAY22`
> 1920×1080 → 3200×1440@90 (read back via `EnumDisplaySettings`); the live tablet likewise drove
> the host to add + apply its own reported mode.
>
> **Driver-blocker update:** the VDD already advertised 2560×1440 and 3840×2160; only 3200×1440
> was missing (now added). The perf audit's "scaled" flags were **DPI artifacts of `Screen.Bounds`
> in a DPI-unaware process** (2048×1152 = 2560×1440÷1.25; 1920×1080 = 3840×2160÷2) — the modes
> *did* apply. `ChangeDisplaySettingsEx` sets 2560×1440@90 / 3200×1440@90 / 3840×2160@60 cleanly
> (verified via `EnumDisplaySettings`). See `second-display-perf-audit.md` — its QHD/4K rows should
> be re-run reading `EnumDisplaySettings`, not `Screen.Bounds`.
>
> **Known refinement (follow-up):** the client sends its *raw* WebView viewport as native_* (e.g.
> the live tablet reported `2700×1907@144`), which `ensure_resolution` then adds to
> `vdd_settings.xml` — messy and pollutes the driver config. Snap native_* to the nearest clean
> advertised mode (e.g. 3200×1440) before sending / before advertising.

## Problem

The tablet client exposes two manual sliders — **Max Resolution** (`#scale_video`) and **Frame
Rate** (`#frame_rate`). The user doesn't want to hand-tune them per device:

- On a big 11" **3.2K tablet (3200×1440, 20:9)**, native looks amazing; 4K is useless (the panel
  can't show it and it just costs bandwidth/encode). Today the user manually drags to ~2K.
- On a small **5" phone**, Full-HD is already more than the panel resolves.

The right resolution is essentially **"the client's own native resolution"** in both cases —
which the app can detect instead of asking. Same for frame rate: use the panel's refresh.

## Key insight — the slider is already native-relative

`calc_max_video_resolution()` in `ts/lib.ts` (~line 81):

```ts
function calc_max_video_resolution(scale) {
    return [ Math.round(scale * innerWidth  * devicePixelRatio),
             Math.round(scale * innerHeight * devicePixelRatio) ];
}
```

`innerWidth × devicePixelRatio` **is the client's native physical resolution**. So `scale = 1.0`
already means "request exactly my native res." The current default is `1.8` (over-requests ~1.8×
native; the host clamps down to the source anyway). **Auto = pin the effective scale to 1.0** and
hide the knob. The "4K is useless" worry disappears on its own: a 3.2K tablet's native is never
4K, and a phone's native is small.

## Two different "resolutions"

1. **Capture / encode resolution** — the `max_width`/`max_height` the client sends; what the host
   *encodes* at. Auto = client native. **Client-only, ships immediately (P1).**
2. **The Windows virtual-display mode** — the actual resolution of the MTT VDD monitor. For a true
   1:1 pixel-perfect result the virtual monitor itself should be **set to the tablet's native
   mode** (3200×1440), so the desktop renders at the tablet's resolution and aspect. **Host +
   driver work (P2)**, and it shares a blocker with the perf audit (below).

## Design

**Default (no knobs):** client auto-detects native resolution + panel refresh rate, requests
those; (P2) the virtual display is set to match — 1:1, no scaling.

**Two toggles** (the sliders move behind an **Advanced** disclosure as a manual override, kept for
weak-link / debugging — *not* removed):

| Toggle | Options | Effect |
|---|---|---|
| **Aspect** | Native (3200×1440, 20:9) / **Force 16:9** (2560×1440) | Some users won't want the tablet's ultrawide aspect imposed on the Windows desktop. 16:9 gives a standard desktop, letterboxed on the tablet. Affects both the requested capture res (P1) and the virtual-display mode (P2). |
| **Quality** | **Native within FPS budget** / Raw native always | "Budget" scales resolution down (e.g. 3.2K→2K) when measured FPS falls below target, so the stream stays sharp *and* smooth. Extends the existing `adaptive_quality` mechanism. "Raw" always requests full native and lets FPS fall where it may. |

**Auto FPS:** request the panel's refresh rate (capped). The tablet panel is 144 Hz; the native
client already asks the compositor for the fastest mode (`requestHighRefreshRate()` in
`MainActivity.kt`). Default cap is the existing display-role default of 90, raise-able to panel max.

### Perf reality (why "budget" is the default Quality mode)

From `docs/second-display-perf-audit.md` (run 2026-08-16): native **1080p@120 is flawless**, but
scaled **QHD@90 only reached ~72 fps** and 4K failed. So **true native 3.2K@90 is unproven and may
not hold 90 fps.** "Native within FPS budget" is therefore the sane default: chase native, back
off to ~2K if the frame rate sags — at 3.2K→2K it still looks great. This is exactly the existing
`evaluate_adaptive()` / `adaptive_factor` loop, just with native as the ceiling instead of the
slider value.

## Phase 1 — client (ships immediately, no driver work)

All in the web frontend. **No wire-protocol change** — the client already sends
`max_width`/`max_height`/`frame_rate`; P1 just changes *how it computes them*.

Files:
- `ts/lib.ts`
  - `calc_max_video_resolution()` / `send_server_config()` (~276): make the effective scale
    **default to native (1.0)** instead of reading `1.8` from the slider. Apply the **Aspect**
    toggle: Native = `innerWidth×dpr × innerHeight×dpr`; Force-16:9 = clamp the wider dimension so
    the ratio is 16:9 (e.g. 3200×1440 → 2560×1440).
  - FPS: default `frame_rate` to the panel refresh (cap 90/panel-max), not the slider. Keep
    `default_fps` logic (`load_settings`, ~315) as the fallback.
  - **Quality** toggle wires into the existing adaptive path (`evaluate_adaptive`,
    `adaptive_factor`, ~1427): "budget" enables backoff with native as ceiling; "raw" disables it.
- `www/templates/index.html`
  - Move the two `.slider-field`s (`#scale_video`, `#frame_rate`, ~166–180) into an **Advanced**
    `<details>`/collapsible override.
  - Add the **Aspect** and **Quality** toggle-rows in the Video Stream section (mirror the
    existing `.toggle-row` markup, e.g. `#stretch` ~124).
- `www/static/style.css` — styling for the Advanced disclosure (reuse `.toggle-row` / section
  styles; minimal new CSS).
- Rebuild TS → JS (see `tsconfig.json` / `package.json`) so the served `lib.js` updates.

P1 alone delivers: auto-native capture res, auto-FPS to panel, the 3.2K→2K perf backoff, and the
16:9 option — with the sliders still reachable under Advanced.

## Phase 2 — host + driver (true 1:1, shares the perf-audit blocker)

Make the **Windows virtual display** adopt the client's native (or 16:9) mode.

**Wire change** (`src/protocol.rs`, `ClientConfiguration` ~4): the client must tell the host the
mode it wants the virtual display set to. Two options:
- **Reuse** the existing `max_width`/`max_height` (already ≈ native at scale 1.0) — lazy, no new
  fields, but conflates "encode cap" with "virtual-display mode".
- **Add** explicit `native_width`/`native_height`/`native_refresh` (clearer, survives the Quality
  backoff shrinking `max_width`). Prefer this — the encode cap and the panel mode are genuinely
  different once "budget" starts shrinking `max_width`.

**Host side** (`src/virtual_display/`): the plumbing already exists —
- `idd_ipc.rs::ensure_resolution()` (~98) inserts a `<resolution>` into
  `C:\VirtualDisplayDriver\vdd_settings.xml` and sends `RELOAD_DRIVER` to advertise it.
- `mod.rs::enable(VirtualDisplayConfig{width,height,refresh_rate})` (~129) advertises + plugs the
  monitor and sets its mode.

  Today this runs **once at startup** from the `--virtual-display WxH@R` flag. P2 makes it
  **driven by the connecting client**: on Config, if the client requested a virtual-display mode,
  call `ensure_resolution` + set the active mode to match (the `ChangeDisplaySettingsEx` step the
  perf harness proved out). Only re-apply when the requested mode actually changes.

**The blocker (shared with the perf audit):** the MTT VDD currently only *advertises* up to
**2048×1152**. `ensure_resolution` is meant to add missing modes, but the perf audit showed the
active-mode switch to 3.2K/QHD didn't take (`ensure_resolution` inserts the `<resolution>` but the
switch still snapped to 2048×1152, and 3200×1440 gave `DISP_CHANGE_BADMODE`). **First concrete P2
step: get the VDD to genuinely advertise 3200×1440 and 2560×1440** (seed `vdd_settings.xml` +
`RELOAD_DRIVER`, confirm `Screen.Bounds` changes), then wire the client-driven path. This unblocks
`docs/second-display-perf-audit.md`'s "Open gap" at the same time — a real native-mode second
display is the prerequisite for both.

## Build order this session

1. **P1 client** — self-contained, no driver risk, immediately usable.
2. **P2 driver prerequisite** — make the VDD advertise 3200×1440 + 2560×1440 and prove a live
   active-mode switch (also unblocks the perf audit's QHD/4K rows).
3. **P2 host wiring** — client reports native/16:9 mode → host sets the virtual display to it.

## Open questions

- **16:9 downscale target:** 3200×1440 → 2560×1440 (crop width, keep 1440 height) vs 2560×1440
  from 2560-wide crop — confirm which reads best on the panel. Default: keep native height, narrow
  width to 16:9.
- **Wire field:** reuse `max_width/height` vs add `native_*` (leaning add — see P2).
- **Refresh cap:** cap auto-FPS at 90 (BUILD-SPEC D5 bar) or let it ride to panel max (144)? Given
  1080p@120 was flawless, panel-max is tempting on low res; tie the cap to the Quality budget.
- **Per-device memory:** should the chosen Aspect/Quality persist per `client_name` so a phone and
  the tablet remember different choices? (localStorage already keys settings per client.)

## Files

- `ts/lib.ts`, `www/templates/index.html`, `www/static/style.css` — P1.
- `src/protocol.rs`, `src/virtual_display/idd_ipc.rs`, `src/virtual_display/mod.rs`, `src/weylus.rs`
  (Config handler) — P2.
- `C:\VirtualDisplayDriver\vdd_settings.xml` — P2 driver prerequisite (advertise the modes).
