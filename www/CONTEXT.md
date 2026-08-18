# CONTEXT — www/

> Static assets + HTML templates served to the tablet/browser client (and Android WebView). Part of Weylus — see /AGENTS.md and /BUILD-SPEC.md.

## What's here
- `templates/index.html` — **the main client**. Holds `#video` (MSE surface) + `#canvas` (WebGL stroke overlay), the glass settings panel, connection/link-quality chrome. Loads `lib.js` and calls `run("{{log_level}}")` ({{…}} = server template var).
- `static/access_code.html` — standalone access-code gate; posts the code to `/` before the client loads. Not templated.
- `static/lib.js` — **GENERATED from `ts/lib.ts` via tsc. Do not hand-edit.**
- `static/style.css` — "Luminous Glass" styling (frosted panels, blue accent, Geist).
- `static/fonts/` — Geist / Geist Mono woff2.
- `static/weylus-mark.png` — logo mark used in the panel/overlays.

## How it fits
The Rust server (`src/web.rs`) renders `index.html` (injecting `log_level`) and serves `static/` assets; `access_code.html` fronts it when an access code is set. The video/input logic all lives in `lib.js`; the HTML is the DOM contract that `lib.ts` queries by element ID. The Android app is a WebView wrapper around this same page.

## Gotchas & conventions
- `static/lib.js` is a build artifact — edit `ts/lib.ts` and re-run tsc, never edit the JS.
- Element IDs in `index.html` are load-bearing: `lib.ts` looks them up directly (`#video`, `#canvas`, `#settings`, `#conn_status`, etc.).
- Vanilla by design — no framework, no bundler (per BUILD-SPEC D10), to stay tiny and off the latency-critical path.
- `?role=display` passive-display mode and shared design tokens are **planned, per BUILD-SPEC** — not present in this HTML/CSS yet.

## When you change this
- Changing markup? Keep IDs consistent with the lookups in `ts/lib.ts`.
- Never edit `static/lib.js` by hand — rebuild from `ts/`.
