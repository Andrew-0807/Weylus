# Design decisions — Weylus frontend

Redesign of the tablet-facing web frontend. Replaces the previous dark
"precision-instrument / terminal" look entirely; keeps all product function,
copy, DOM ids, and behavior hooks. Surface mode: **Operate** — a control panel
touched repeatedly mid-drawing, so the interface must recede and communicate
state at a glance.

## Direction: Luminous Glass
An iPadOS / visionOS **Control Center sheet** that floats over your live
artwork. Frosted, light-adaptive, receding. It explicitly refuses the dark
tactical HUD and its monospace-gauge cliché that the previous build shipped.

## Core material: functional glass
The settings sheet and every overlay are translucent frosted glass
(`backdrop-filter: blur(30px) saturate(180%)`) over the live video. Not
decoration — you see your own artwork through the instrument, and the glass
picks up its color, so controls never fully occlude the canvas.

- The sheet **floats**, inset 12px from the edge, all corners rounded
  (`--r-sheet: 26px`), with a soft offset+blur shadow and a light top rim.
- Inside, controls are grouped into recessed **wells** (`--r-well: 18px`,
  `--well` fill) — the iOS grouped-list pattern. No nested raised cards.

## Color — light-adaptive, one accent
Light is the default; dark arrives via `prefers-color-scheme: dark`. The glass
material keeps text legible over *any* artwork in either mode (verified:
near-black on light glass over dark art; white on dark glass over bright art).

- `--accent` **#2f6bff** (serene blue), hover #4f83ff, active #2357db,
  dim rgba(47,107,255,.15). White on accent = 4.5:1 (AA).
- Light: glass rgba(255,255,255,.72) · well rgba(118,130,156,.10) ·
  fg #0b0d14 · secondary #596174 · hairline rgba(12,18,40,.08).
- Dark: glass rgba(28,30,40,.72) · well rgba(255,255,255,.07) ·
  fg #f5f7fb · secondary rgba(236,239,247,.64).
- Status: ok #17b368 · warn #ef9d16 · err #f0433c (brightened in dark).

## Typography
**Geist** (self-hosted woff2, weights 400/500/600) for everything, with
`font-variant-numeric: tabular-nums` on gauges (FPS, latency, slider values).
No monospace as UI chrome — the previous build's "technical" costume is gone.
**Geist Mono** survives in exactly one place: the real `<pre>` telemetry log,
where it belongs (actual code/data). Self-hosted because the tablet reaches the
host over LAN and may have no internet.

## Brand mark
The violet wyvern (`www/static/weylus-mark.png`) sits beside the "Weylus"
wordmark in the header, on the handle, on the connection overlay, and on the
access card. Its violet reads as a deliberate two-tone against the blue accent
(adjacent hues), a small brand pop.

## Radii, depth & motion
- Radii: sheet 26 · well 18 · control 13 · small 9 · pills for toggles.
- Depth: soft shadows, always offset + blur (`--shadow-sheet`, `--shadow-pop`).
  Glass carries a light top rim as its material edge, not a flat border.
- Motion: iOS spring ease `cubic-bezier(0.32,0.72,0,1)`. One authored moment —
  the sheet springs in over 440ms; toggles/sliders 200ms; connecting-state dot
  pulse. No scroll-cinema — this is a tool touched dozens of times per session.

## Signature moves
- Floating frosted Control Center sheet, not an edge-flush drawer.
- Grouped inset wells with hairline row separators (iOS settings).
- Live status pill (connected / connecting / disconnected) in the header.
- iOS-style pill toggles and round-thumb sliders that fill in accent.
- Full-screen glass connection states (connecting / reconnecting / offline).
- Access-code page as a centered glass card over a soft accent-tinted scrim.

## Scope
1. Main control panel — `www/templates/index.html`, `www/static/style.css`
2. Access-code page — `www/static/access_code.html`
3. Connection & empty states — full-screen glass overlays (`ts/lib.ts` hooks)
4. Native desktop panel — `src/gui.rs` (FLTK): same identity, native execution
   (no glass/blur). Charcoal `#101218` window, blue `#2f6bff` accent, Helvetica
   for UI + Courier only for the log, "Weylus" wordmark + wyvern mark, plain
   section titles. Web asset routes for the mark/fonts live in `src/web.rs`.

## Constraints (hard)
- Stack unchanged: plain TypeScript (`tsc`), Handlebars templates, hand-written
  CSS. No framework, no bundler.
- Touch-first: ≥44px targets, safe-area insets, one-handed reach, `touch-action`
  intact.
- Preserve all existing DOM ids / behavior hooks the TS relies on; restyle,
  don't rewire.
- Fonts and all assets served offline from `www/static`.

## Not yet done
- Live visual QA over a real mirrored stream (needs the running Rust host + a
  tablet client) — verified so far against a simulated artwork backdrop only.
- FLTK can't load woff2, so the native panel uses Helvetica rather than Geist;
  a bundled Geist TTF could close that gap if desired.
