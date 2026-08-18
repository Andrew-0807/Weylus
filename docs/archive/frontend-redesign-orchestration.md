# Frontend Redesign — Multi-Agent Orchestration Plan

> Status: COMPLETED
> Owner: @Andrew-0807
> Last updated: 2026-08-14
> Design contract: see [`DESIGN.md`](../DESIGN.md) & [`docs/redesign-contract.md`](redesign-contract.md)

This document describes how to execute the Weylus frontend redesign as a **deterministic
multi-agent workflow** — what fans out, what runs serially, where the barriers are, and how
file ownership is partitioned so parallel agents never collide. It is written to be run with
the `Workflow` tool (a concrete script skeleton is in §8) but reads as a standalone plan.

The design decisions themselves (register, palette, type, motion, scope) are frozen in
`DESIGN.md`. This document is only about *how the work is parallelized and verified*.

---

## 1. Goals & non-goals

**Goal:** replace the incumbent tablet-facing web frontend with a "precision instrument"
design (dark-first, functional frosted glass over live video, electric-ink-violet accent,
self-hosted Geist), and harmonize the native FLTK desktop panel to the same language — built
by a fleet of coordinated agents rather than one linear pass.

**Non-goals:** no framework/bundler introduction (stack stays plain TS + Handlebars + CSS);
no product/behavior changes; no rewrite of the WebSocket/protocol/capture layers.

---

## 2. The invariants that make parallelism safe

These are hard facts about the codebase; every agent is briefed on them.

| Invariant | Consequence for orchestration |
|---|---|
| **Element IDs in `index.html` are the contract with `ts/lib.ts`** (e.g. `#enable_video`, `#conn_status`, `#link_quality`, `#fps`, `#latency`, `#window`, `#frame_rate`, `#settings`, `#handle`, `#vanish`, `#canvas`, `#video`). | Restyle must **preserve every ID**. The frozen contract (Stage 0) enumerates them; agents diff against it. |
| Connection state is **class-driven**: `set_conn_status` sets `class="conn-status conn-status--<state>"`; link quality sets `link-quality--<state>`. | New overlays reuse these state classes — no new TS state machine, just show/hide hooks. |
| Web assets are embedded via `include_str!` in `web.rs`, but `--custom-index-html` / `--custom-access-html` / `--custom-style-css` / `--custom-lib-js` read from disk at runtime. | Agents can **live-iterate without a full rebuild** — verification uses these flags. |
| `lib.js` is generated from `ts/lib.ts` by `tsc` (via `build.rs`). | The TS agent's output must compile; verify runs `tsc`. |
| Desktop panel is **FLTK** (`src/gui.rs`), a native stack with no CSS. | Fully independent of the web track — natural parallel branch; "same identity, native execution", not a glass pixel-match. |

**The single-file-ownership rule:** each mutable file has exactly one owning agent for the
duration of a stage. The redesign touches six naturally-separate files, so six agents can own
one each with zero merge conflict:

| File | Owner |
|---|---|
| `www/static/style.css` (+ `www/static/fonts/`) | Design-System agent |
| `www/templates/index.html` (panel markup **and** overlay markup) | Panel agent |
| `www/static/access_code.html` | Login agent |
| `ts/lib.ts` (overlay show/hide hooks only) | States agent |
| `src/gui.rs` (+ `src/config.rs` theme defaults) | Native agent |
| `docs/redesign-contract.md` | Contract agent (Stage 0 only) |

---

## 3. Orchestration shape (why serial where, parallel where)

```
Stage 0  CONTRACT (1 agent, BARRIER)
             │  freezes tokens, class names, HTML skeletons, ID list, overlay state map
             ▼
   ┌─────────────────────────── fan out on the frozen contract ───────────────────────────┐
   │                                                                                        │
Stage 1  DESIGN SYSTEM            Stage 2  CONSUMERS (parallel)          (parallel branch)  │
  style.css + fonts               ├─ Panel   → index.html               Native → gui.rs    │
  (1 agent, critical path)        ├─ Login   → access_code.html         + config.rs        │
                                  └─ States  → ts/lib.ts hooks          (1 agent)           │
   │                                     │                                    │             │
   └──────────────┬──────────────────────┴────────────────────────────────────┘            │
                  ▼                                                                          │
Stage 3  VERIFY (pipeline per surface): tsc/cargo build → screenshot desktop+mobile         │
                  → impeccable detector → adversarial design-critique panel                  │
                  ▼                                                                          │
Stage 4  INTEGRATE & BATCH-FIX (1–2 agents): apply the single fix batch → 1 confirm round   │
                  ▼                                                                          │
                DONE                                                                         │
```

**Why Stage 0 is a barrier:** the contract is the interface that decouples CSS from HTML from
TS. Freeze it once, and Stage 1 + Stage 2 + the native branch all build against it in parallel
without waiting on each other's *implementation*. This is what converts a naturally-serial
"tokens → components → markup → wiring" chain into a wide fan-out.

**Why Stage 1 (CSS) is a single agent, not fanned out:** a design system rewards single
authorship — splitting `style.css` across agents produces inconsistent spacing/radius/shadow
decisions and reintroduces the single-file conflict. One owner, high reasoning effort. It is
the critical path; everything visual depends on it.

**Why the native branch runs parallel to the entire web track:** `src/gui.rs` shares no files
and no CSS with the web surfaces; it only needs the frozen palette/type values from the
contract. It can run start-to-finish alongside Stage 1+2.

**Why Stage 3 is a pipeline, not a barrier:** each surface can verify the moment its files are
ready — the login page doesn't wait for the panel. Use `pipeline()`, not `parallel()`.

---

## 4. Stage detail

### Stage 0 — Contract (serial, 1 agent, ~high effort)
**Input:** `DESIGN.md`, current `index.html`, `style.css`, `ts/lib.ts` grep of IDs.
**Produces** `docs/redesign-contract.md` **and** a structured contract object:
- Exact token values (copy from `DESIGN.md`; resolve any gaps — press/active states, focus ring, glass rim highlight, overlay scrim).
- Component inventory: for each component (glass panel, section header, toggle, slider+readout, button variants, select, text input, connection pill, link-quality gauge, stat readout, full-screen overlay) → its class names + the exact HTML skeleton consumers must emit.
- **ID preservation list**: every `id` currently referenced by `ts/lib.ts` (authoritative — do not rename).
- Overlay state map: `connecting` / `reconnecting` / `disconnected` / `no-signal` → which scrim + copy + which existing state class drives it.
- Font manifest: Geist Sans + Geist Mono woff2 filenames, `@font-face` blocks, expected `www/static/fonts/` paths and licenses (OFL — bundle allowed).
- **Brand-mark manifest:** subset a Nerd Font to the single glyph `nf-fa-dragon` (**U+EEF8**) → `www/static/fonts/weylus-mark.woff2` for web (`<i class="wordmark__mark">`), plus a rendered PNG (`www/static/weylus-mark.png` or embedded bytes) for the FLTK header. No dependency on an installed Nerd Font.
**Gate:** contract enumerates 100% of the IDs found by `grep getElementById ts/lib.ts`.

### Stage 1 — Design System (serial on its file; parallel to Stage 2 + native)
**Owns:** `www/static/style.css`, `www/static/fonts/`.
**Does:** full `:root` token layer (dark-first + `prefers-color-scheme` light variant), reset,
self-hosted `@font-face`, and every component's CSS per the contract, including the full-screen
overlay states and the glass material (`backdrop-filter: blur() saturate()` with a solid
fallback). No inline styles; all values from tokens.
**Gate:** no hardcoded colors outside `:root`; AA contrast on glass (checked in Stage 3);
`backdrop-filter` has an opaque fallback for unsupported browsers.

### Stage 2 — Consumers (parallel fan-out, all against frozen contract)
- **Panel agent → `index.html`:** restyle markup to the component classes; add the full-screen
  overlay container markup; **preserve every ID**. Handlebars `{{#if}}` blocks and `{{log_level}}` untouched.
- **Login agent → `access_code.html`:** rebuild as the centered glass keypad-card; keep the
  `form action="/"` + `#access_code` input name/id (server contract).
- **States agent → `ts/lib.ts`:** add minimal show/hide hooks that map the existing
  `conn-status--*` / `link-quality--*` transitions onto the new overlay container. No behavior
  change to input/video/websocket code. Must compile under `tsc`.

### Native branch — Desktop panel (parallel to whole web track, 1 agent)
**Owns:** `src/gui.rs`, `src/config.rs` (theme defaults only).
**Does:** apply the violet accent + dark palette via `fltk-theme` scheme and per-widget
`set_color`/`set_label_color`; consistent section rules, restyled Start/Stop, tuned
status/USB/VD colors, Geist/Helvetica-family label sizing, tightened spacing constants; add
the dragon-mark PNG to the window header.
**Remove the `ThemeType` theme dropdown** (the "Theme:" row in the Input & Appearance section):
apply the new dark identity unconditionally at startup. Drop the `choice_theme` widget + its
callback in `gui.rs`; leave/prune `ThemeType` in `config.rs` accordingly (keep the field for
config-file back-compat, stop reading it for a selector).
**Honest ceiling:** no glass/blur; this is a cohesive native re-skin, not a web match.
**Gate:** `cargo build` succeeds on the host OS; screenshot shows cohesive palette; no theme selector present.

### Stage 3 — Verify (pipeline per surface)
For each surface, as soon as its files land:
1. Build: `tsc` (web) / `cargo build` (native).
2. Serve with `--custom-*` flags; screenshot **desktop + mobile widths together** (one batch).
3. Run impeccable detector: `node .agents/skills/impeccable/scripts/detect.mjs --json <targets>`.
4. Adversarial **design-critique panel** — parallel judges, diverse lenses (see §6).
Findings flow to Stage 4. Do **not** loop here.

### Stage 4 — Integrate & batch-fix (synthesis, 1–2 agents)
Apply the single consolidated fix batch from Stage 3, re-run the detector + one screenshot
confirm round, then **stop** (impeccable's bounded-verification rule — no open-ended polish).

---

## 5. Conflict & risk management

| Risk | Mitigation |
|---|---|
| Two agents edit `style.css` | Single owner (Design-System agent). Never split the design system. |
| Panel + States both edit `index.html` | Panel agent owns *all* `index.html` markup (incl. overlay container); States agent touches only `ts/lib.ts`. |
| Renamed/dropped ID breaks TS wiring | Stage 0 freezes the ID list; Stage 3 diffs `grep id=` in `index.html` against it. |
| `backdrop-filter` unsupported on an old tablet browser | Opaque glass fallback token; verify on a non-blur path. |
| Geist licensing | Geist is SIL OFL — bundling woff2 in `www/static/fonts/` is permitted; record license in contract. |
| Native re-skin over-promises | Ceiling stated up front; native is a separate branch with its own gate. |
| Unavoidable shared-file edit appears mid-run | Give that pair `isolation: 'worktree'` and add a merge sub-step; otherwise avoid by re-partitioning ownership. |
| Handlebars template syntax mangled | Panel agent briefed to preserve `{{...}}` blocks verbatim; Stage 3 renders via the server to catch breakage. |

---

## 6. Quality gates (the adversarial layer)

Stage 3's critique panel runs **diverse lenses in parallel** per surface, each returning a
structured verdict; a finding is actioned only if it is real:

- **Craft-floor lens** — impeccable bans (AI-slop gradients, default fonts, generic 3-col, em-dash/middle-dot in copy, unearned glass). Glass here is *earned* (over live video) — the lens confirms it's used only where functional.
- **Hierarchy lens** — is the primary action per surface unmistakable; do the instrument readouts read as gauges.
- **Touch-ergonomics lens** — 44px targets, one-handed reach, safe-area insets, `touch-action` preserved.
- **State-coverage lens** — connecting / reconnecting / disconnected / no-signal all render; no blank-black-screen moments.
- **Contract lens** — every frozen ID present; `tsc` + `cargo` build; Handlebars intact.

Majority-real across lenses → fix in Stage 4. This is the "perspective-diverse verify" pattern:
each lens catches a failure mode the others can't.

---

## 7. Execution parameters

- **Concurrency:** the fan-out (Stage 1 + Stage 2×3 + native) is 5 concurrent agents — within the per-workflow cap.
- **Effort:** Stage 0 contract and Stage 1 CSS = high (they define/anchor everything). Consumer markup = medium. Native = medium. Verify judges = medium–high.
- **Models:** inherit session model; no per-agent override needed.
- **Isolation:** none required (single-file ownership avoids conflicts). Reserve `worktree` only if a shared-file edit becomes unavoidable.
- **Live iteration:** run the server with `--custom-style-css www/static/style.css --custom-index-html www/templates/index.html --custom-lib-js www/static/lib.js --custom-access-html www/static/access_code.html` so agents see changes without a rebuild.

---

## 8. Runnable Workflow skeleton

Drop-in for the `Workflow` tool. Schemas elided for brevity where obvious; fill from §4.

```js
export const meta = {
  name: 'weylus-frontend-redesign',
  description: 'Rebuild the Weylus tablet frontend (precision-instrument design) + harmonize the native panel',
  phases: [
    { title: 'Contract' },
    { title: 'Build' },     // CSS + consumers + native, all parallel
    { title: 'Verify' },
    { title: 'Integrate' },
  ],
}

// ── Stage 0: freeze the interface (barrier) ──────────────────────────────────
phase('Contract')
const contract = await agent(
  `Read DESIGN.md and ts/lib.ts. Produce docs/redesign-contract.md AND return the structured
   contract: token values, component inventory (class names + HTML skeletons), the FULL list of
   element IDs referenced by ts/lib.ts (authoritative, do not rename), the overlay state map,
   the Geist font manifest, and the brand-mark manifest (subset nf-fa-dragon U+EEF8 -> woff2 for
   web + PNG for FLTK). Freeze it.`,
  { label: 'contract', phase: 'Contract', effort: 'high', schema: CONTRACT_SCHEMA }
)

// ── Stage 1+2 + native: fan out on the frozen contract (parallel) ────────────
phase('Build')
const built = await parallel([
  () => agent(`Author www/static/style.css in full + self-host Geist woff2 into www/static/fonts/,
               per this contract: ${JSON.stringify(contract)}. Single owner of style.css. Dark-first
               + prefers-color-scheme light. Functional glass with opaque fallback.`,
              { label: 'design-system', phase: 'Build', effort: 'high' }),

  () => agent(`Restyle www/templates/index.html to the component classes in the contract; add the
               full-screen overlay container markup; PRESERVE every ID; keep Handlebars {{...}} blocks
               verbatim. Contract: ${JSON.stringify(contract)}`,
              { label: 'panel:index.html', phase: 'Build', effort: 'medium' }),

  () => agent(`Rebuild www/static/access_code.html as the glass keypad-card. Keep form action="/" and
               the #access_code input. Contract: ${JSON.stringify(contract)}`,
              { label: 'login:access_code.html', phase: 'Build', effort: 'medium' }),

  () => agent(`Add minimal overlay show/hide hooks to ts/lib.ts mapping existing conn-status--*/
               link-quality--* transitions onto the overlay container. Must compile under tsc. No
               behavior change. Contract: ${JSON.stringify(contract)}`,
              { label: 'states:lib.ts', phase: 'Build', effort: 'medium' }),

  () => agent(`Harmonize the native FLTK panel: src/gui.rs + src/config.rs to the violet/dark palette
               via fltk-theme + per-widget colors; add the dragon-mark PNG to the header; REMOVE the
               ThemeType "Theme:" dropdown (apply dark unconditionally). No glass. cargo build must pass.
               Contract palette: ${JSON.stringify(contract)}`,
              { label: 'native:gui.rs', phase: 'Build', effort: 'medium' }),
])

// ── Stage 3: verify each surface as it's ready, then critique panel (pipeline) ─
phase('Verify')
const SURFACES = ['index.html', 'access_code.html', 'native']
const verdicts = await pipeline(
  SURFACES,
  s => agent(`Build (tsc or cargo), serve with --custom-* flags, screenshot desktop+mobile, run
              the impeccable detector on ${s}. Return findings.`,
             { label: `verify:${s}`, phase: 'Verify', schema: FINDINGS_SCHEMA }),
  (findings, s) => parallel(
    ['craft-floor', 'hierarchy', 'touch-ergonomics', 'state-coverage', 'contract']
      .map(lens => () => agent(`Judge ${s} through the ${lens} lens against DESIGN.md + the frozen
                                contract. Is each finding real? ${JSON.stringify(findings)}`,
                               { label: `critique:${s}:${lens}`, phase: 'Verify', schema: VERDICT_SCHEMA }))
  ).then(vs => ({ surface: s, findings, real: vs.filter(Boolean).filter(v => v.isReal) }))
)

// ── Stage 4: one batched fix pass, one confirm, stop ─────────────────────────
phase('Integrate')
const realFindings = verdicts.filter(Boolean).flatMap(v => v.real)
await agent(`Apply ALL of these confirmed findings in one batch, then re-run the detector + one
             screenshot confirm round and stop (no open-ended polish): ${JSON.stringify(realFindings)}`,
            { label: 'integrate', phase: 'Integrate', effort: 'high' })

return { contract, built, verdicts }
```

---

## 9. Decisions — RESOLVED (2026-08-14)

1. **Brand mark:** dragon glyph **`nf-fa-dragon` (U+EEF8)** beside the "Weylus" wordmark
   (Nerd Fonts has no wyvern; the winged dragon reads as one). Subsetted single-glyph woff2 for
   web + rendered PNG for FLTK. Colored with the violet accent / `currentColor`.
2. **Native FLTK panel:** **in scope this run** — built on its own parallel branch.
3. **Desktop `ThemeType` dropdown:** **removed** — new dark identity applied unconditionally.

All three are baked into the Stage 0 contract brief and the Stage-1/native agent prompts above.
The fan-out is ready to run.

---

## 10. Execution Record (COMPLETED 2026-08-14)

1. **Stage 0 (Contract Barrier):** Authored & frozen [`docs/redesign-contract.md`](redesign-contract.md). Mapped 100% of DOM IDs (42 total) and defined tokens, markup skeletons, overlay state maps, and brand font specs.
2. **Stage 1 (Design System):** Rewrote `www/static/style.css` with dark-first tokens, light mode overrides, `.glass-panel` frosted glass material (`backdrop-filter: blur(16px)`), self-hosted Geist Sans / Geist Mono font manifests, and custom control styling.
3. **Stage 2 (Consumers & States):**
   - Panel (`www/templates/index.html`): Restyled UI to precision instrument components; preserved all DOM IDs and Handlebars tags; added `#connection_overlay`.
   - Login (`www/static/access_code.html`): Rebuilt centered `.access-card.glass-panel` keypad card.
   - States (`ts/lib.ts`): Added connection state hooks for `#connection_overlay` (`connecting`, `reconnecting`, `disconnected`, `no-signal`); compiled cleanly to `www/static/lib.js`.
4. **Native Branch (FLTK Panel):** Harmonized `src/gui.rs` and `src/config.rs` with electric ink violet and dark palette; removed legacy `ThemeType` dropdown; added dragon mark PNG header.
5. **Verification & Clean Suite:** Verified via `cargo check --bin weylus`, `cargo fmt --all -- --check`, `cargo test --bin weylus`, and `npx tsc` (100% passing).

