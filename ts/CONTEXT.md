# CONTEXT — ts/

> Vanilla-TypeScript tablet/browser client: MSE video playback + input round-trip. Part of Weylus — see /AGENTS.md and /BUILD-SPEC.md.

## What's here
- `lib.ts` — the entire client. Single file, no modules/framework/bundler. Compiles to `../www/static/lib.js` via `tsc`.

## What lib.ts does
- **MSE video pipeline** (`handle_messages`): on a `"NewVideo"` control message opens a `MediaSource`/`ManagedMediaSource`, adds a `SourceBuffer` for `video/mp4; codecs="avc1.4D403D"` (fMP4 H.264), and feeds binary WebSocket frames through a `queue` → `appendBuffer`, trimming to `MAX_BUFFER_LENGTH` (20s) and seeking to live to stay low-latency.
- **WebSocket lifecycle** (`connect`/`on_disconnect`): `ws://…/ws` + `location.search` (URL query is forwarded — access code etc.), `binaryType="arraybuffer"`. Auto-reconnect with exponential backoff + jitter capped at 30s; `user_closed` guards against reconnecting on unload.
- **Input capture**: `PointerHandler`/`PEvent` (mouse/pen/touch, pressure/tilt/twist, coalesced events, custom input areas), `KeyboardHandler`/`KEvent`, `WEvent` (wheel). Each serialized to JSON tagged messages (`PointerEvent`, `KeyboardEvent`, `WheelEvent`) matching `src/protocol.rs`.
- **RTT probes** (`send_ping`/`on_pong`): stamps `performance.now()` into a `Ping`, server echoes `Pong`; single-clock RTT drives the link-quality pill.
- **Adaptive quality** (`evaluate_adaptive`): downscales requested resolution via `adaptive_factor` when buffer lag builds or fps collapses; restores when healthy.
- Also: WebGL `Painter` stroke-preview overlay, settings panel persisted to `localStorage`, capturable-list, `Config` messages to the server.

## How it fits
Client half of the pipeline. The Rust server (`src/web.rs`/`websocket.rs`) serves this compiled JS, streams fMP4 video down the same socket, and injects the input events this file sends. The **identical** compiled code runs inside the Android WebView shell — there is no separate Android UI.

## Gotchas & conventions
- Message shapes MUST stay in sync with `src/protocol.rs` (Rust enum tags = JSON keys).
- `strict: false` in tsconfig; heavy use of `as`/non-null DOM lookups tied to `index.html` element IDs — HTML and TS are coupled.
- BUILD-SPEC role-via-URL (D7): the session role is read **once** in `init()` from `?role=` (`display` | `drawing`; missing/unknown → `drawing`, the full default behavior). `session_role === "display"` (`is_passive_display()`) makes the client a passive video surface — it adds `body.role-display` (CSS hides `#settings`, `#handle`, `#canvas`, `#debug_overlay`) and **never attaches** `PointerHandler`/`KeyboardHandler` (all three construction sites are gated), keeping the latency-critical path clean while reconnect/MSE/status overlays keep working. The role param is only *read* for branching; the full `location.search` (incl. `role`) is still forwarded to the WS url verbatim. Perf HUD via `?perf=1` and design tokens shared with desktop are still planned.

## When you change this
- Rebuild with `npx tsc` (root `tsconfig.json`, `rootDir: ts` → `outDir: www/static`). Do not hand-edit `www/static/lib.js`.
- If you touch any message, update `src/protocol.rs` to match, and re-check element IDs against `www/templates/index.html`.
