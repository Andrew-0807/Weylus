# Weylus Frontend Redesign — Interface Contract

> **Status:** FROZEN  
> **Stage:** Stage 0 (Contract Barrier)  
> **Author:** Stage 0 Contract Agent  
> **Date:** 2026-08-14  
> **Source Specs:** [`DESIGN.md`](../DESIGN.md), [`docs/frontend-redesign-orchestration.md`](frontend-redesign-orchestration.md), `www/templates/index.html`, `www/static/access_code.html`, `www/static/style.css`, `ts/lib.ts`

---

## 1. Design Tokens & Palette

All web components, overlays, and pages must derive their visual presentation strictly from these CSS custom properties. No hardcoded hex or rgba color literals are permitted outside `:root` declarations in `style.css`.

### 1.1 Core Token Palette

```css
:root {
  /* ── Canvas & Surfaces ── */
  --bg-canvas:          #0b0b0f;
  --bg-panel:           rgba(18, 18, 26, 0.72);
  --bg-panel-solid:     #12121a; /* Opaque fallback for non-blur browsers */
  --bg-inset:           rgba(255, 255, 255, 0.04);
  --bg-control:         rgba(255, 255, 255, 0.07);
  --bg-control-hover:   rgba(255, 255, 255, 0.12);
  --bg-control-active:  rgba(255, 255, 255, 0.18);
  --overlay-scrim:      rgba(7, 7, 10, 0.82);

  /* ── Hairline Borders & Glass Rims ── */
  --border:             rgba(255, 255, 255, 0.08);
  --border-strong:      rgba(255, 255, 255, 0.16);
  --glass-rim-top:      rgba(255, 255, 255, 0.12);
  --glass-rim-bottom:   rgba(0, 0, 0, 0.40);

  /* ── Accent (Electric Ink Violet) ── */
  --accent:             #6d5cff;
  --accent-hover:       #8577ff;
  --accent-active:      #5b4be0;
  --accent-dim:         rgba(109, 92, 255, 0.15);
  --accent-glow:        rgba(109, 92, 255, 0.35);

  /* ── Foreground / Typography ── */
  --fg:                 #f4f4f8;
  --fg-secondary:       #9a9aa6;
  --fg-muted:           #71717a;
  --fg-disabled:        #55555f;

  /* ── Functional Status Colors (Tuned for Glass) ── */
  --status-ok:          #22c55e;
  --status-ok-dim:      rgba(34, 197, 94, 0.15);
  --status-warn:        #f59e0b;
  --status-warn-dim:    rgba(245, 158, 11, 0.15);
  --status-err:         #ef4444;
  --status-err-dim:     rgba(239, 68, 68, 0.15);

  /* ── Geometry & Radius ── */
  --radius-sm:          6px;
  --radius-md:          10px;
  --radius-lg:          14px;
  --radius-xl:          20px;
  --radius-pill:        999px;

  /* ── Material & Blur Tokens ── */
  --backdrop-blur:      blur(16px) saturate(180%);
  --backdrop-blur-heavy: blur(24px) saturate(200%);

  /* ── Focus Rings & Shadows ── */
  --focus-ring:         0 0 0 2px var(--accent-hover), 0 0 0 4px var(--accent-dim);
  --shadow-glass:       0 20px 40px rgba(0, 0, 0, 0.45), 0 0 0 1px var(--border);
  --shadow-panel:       -10px 0 30px rgba(0, 0, 0, 0.50);

  /* ── Geometry Dimensions ── */
  --panel-width:        18rem;
  --panel-handle:       2.75rem;

  /* ── Motion & Timing ── */
  --ease-out-expo:      cubic-bezier(0.16, 1, 0.3, 1);
  --dur-panel:          280ms;
  --dur-control:        160ms;
  --dur-fast:           100ms;
}

/* ── Light Mode Override (prefers-color-scheme: light) ── */
@media (prefers-color-scheme: light) {
  :root {
    --bg-canvas:          #f4f4f8;
    --bg-panel:           rgba(244, 244, 248, 0.82);
    --bg-panel-solid:     #e8e8ed;
    --bg-inset:           rgba(0, 0, 0, 0.03);
    --bg-control:         rgba(0, 0, 0, 0.06);
    --bg-control-hover:   rgba(0, 0, 0, 0.10);
    --bg-control-active:  rgba(0, 0, 0, 0.15);
    --overlay-scrim:      rgba(240, 240, 245, 0.85);

    --border:             rgba(0, 0, 0, 0.10);
    --border-strong:      rgba(0, 0, 0, 0.18);
    --glass-rim-top:      rgba(255, 255, 255, 0.60);
    --glass-rim-bottom:   rgba(0, 0, 0, 0.10);

    --fg:                 #111116;
    --fg-secondary:       #666672;
    --fg-muted:           #888894;
    --fg-disabled:        #a0a0ab;

    --shadow-glass:       0 12px 32px rgba(0, 0, 0, 0.12), 0 0 0 1px var(--border);
    --shadow-panel:       -10px 0 25px rgba(0, 0, 0, 0.10);
  }
}
```

---

## 2. Component Inventory & Markup Skeletons

Consumers (`index.html`, `access_code.html`, `ts/lib.ts`) **must** strictly generate and target these canonical HTML skeletons and CSS class names.

### 2.1 Glass Panel (`#settings` & `#handle`)
The slide-out settings panel uses functional translucent frosted glass floating over live video.

```html
<div id="settings" class="glass-panel">
  <div id="handle" aria-label="Toggle settings panel" role="button" tabindex="0">
    <i class="weylus-mark" aria-hidden="true">&#xEEF8;</i>
  </div>
  <div id="settings_scroll">
    <!-- Header & Sections -->
  </div>
</div>
```

### 2.2 Section Header
Section headers act as technical labels over a hairline divider.

```html
<section class="settings-section">
  <h3 class="settings-section__title">Capture</h3>
  <!-- Section content -->
</section>
```

### 2.3 Toggle Switch
Touch-first 44px min target toggle switch.

```html
<label class="toggle-row">
  <span class="toggle-row__label">
    Enable Video
    <span class="toggle-row__sub">Stream H.264 video to tablet</span>
  </span>
  <span class="toggle">
    <input type="checkbox" id="enable_video" checked />
    <span class="toggle__track"><span class="toggle__thumb"></span></span>
  </span>
</label>
```

### 2.4 Slider Field with Numeric Output
Range sliders with live tabular readout.

```html
<div class="slider-field">
  <div class="slider-field__header">
    <label class="slider-field__label" for="scale_video">Max Resolution</label>
    <output class="slider-field__value">1920x1080</output>
  </div>
  <input type="range" id="scale_video" min="0.1" max="2" step="0.01" value="1.8" />
</div>
```

### 2.5 Button Variants
Buttons provide clear visual hierarchy across `primary`, `secondary`, and `sm`/`icon` styles.

```html
<!-- Primary Button -->
<button class="btn btn--primary">
  <span>Submit Code</span>
</button>

<!-- Secondary Button -->
<button id="refresh" class="btn btn--secondary btn--sm">
  <svg class="btn__icon" width="14" height="14" viewBox="0 0 14 14" fill="none">
    <path d="M11.5 7a4.5 4.5 0 1 1-1.02-2.85" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/>
    <path d="M10 2.5V5.5H13" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>
  </svg>
  Refresh
</button>
```

### 2.6 Select Input
Custom dropdown select with chevron indicator.

```html
<div class="field-group">
  <label class="field-label" for="window">Window</label>
  <div class="select-wrap">
    <select id="window"></select>
  </div>
</div>
```

### 2.7 Text Input
Inputs support touch interactions (`touch-action: auto !important`).

```html
<div class="field-group field-group--col">
  <label class="field-label" for="client_name">Client Name</label>
  <input type="text" id="client_name" class="text-input" placeholder="e.g. my-ipad" />
  <span class="field-hint">Optional — helps distinguish multiple devices</span>
</div>
```

### 2.8 Connection Pill (`#conn_status`)
Sticky header live status badge.

```html
<div id="conn_status" class="conn-status conn-status--connecting" aria-live="polite" aria-label="Connection status">
  <span class="conn-status__dot"></span>
  <span class="conn-status__label">Connecting</span>
</div>
```

### 2.9 Link Quality Gauge (`#link_quality` & `#latency`)
Monospace latency readout and signal strength gauge.

```html
<section id="link_section" class="settings-section settings-section--stats">
  <span class="stat-label">Link</span>
  <span id="link_quality" class="link-quality link-quality--good">
    <span class="link-quality__dot"></span>
    <span class="link-quality__label">Good</span>
    <output id="latency" class="link-quality__latency">12 ms</output>
  </span>
</section>
```

### 2.10 Stat Readout (`#fps`)
Right-aligned tabular fps readout.

```html
<section id="stats_section" class="settings-section settings-section--stats">
  <span class="stat-label">FPS (receiving)</span>
  <output id="fps" class="stat-value">60</output>
</section>
```

### 2.11 Fullscreen Connection Overlay (`#connection_overlay`)
Full-screen frosted glass overlay for signal acquisition, reconnecting, and offline states.

```html
<div id="connection_overlay" class="connection-overlay connection-overlay--connecting hide">
  <div class="connection-overlay__card glass-panel">
    <div class="connection-overlay__mark">
      <i class="weylus-mark" aria-hidden="true">&#xEEF8;</i>
    </div>
    <h1 class="connection-overlay__title">Connecting to Weylus Host</h1>
    <p class="connection-overlay__status">
      <span class="connection-overlay__dot"></span>
      <span class="connection-overlay__text">Establishing low-latency stream...</span>
    </p>
    <p class="connection-overlay__sub">Make sure the Weylus desktop panel is running on your host machine.</p>
  </div>
</div>
```

### 2.12 Access Code Glass Keypad Card (`.access-card`)
Centered glass keypad-card for `www/static/access_code.html`.

```html
<div class="access-viewport">
  <div class="access-card glass-panel">
    <div class="access-card__header">
      <i class="weylus-mark access-card__mark" aria-hidden="true">&#xEEF8;</i>
      <h2>Weylus Host Access</h2>
      <p>Enter the access code shown on the desktop panel</p>
    </div>
    <form action="/" method="GET" class="access-card__form">
      <div class="field-group">
        <label for="access_code" class="field-label">Access Code</label>
        <input type="text" id="access_code" name="access_code" class="text-input text-input--lg" autocomplete="off" autofocus required />
      </div>
      <button type="submit" class="btn btn--primary btn--lg">
        <span>Connect</span>
      </button>
    </form>
  </div>
</div>
```

---

## 3. Authoritative ID Preservation List

Every single DOM ID listed below is hardwired into `ts/lib.ts`, `www/templates/index.html`, `www/static/access_code.html`, or `src/web.rs`.  
**CRITICAL INVARIANT:** No agent may rename, alter spelling of, or remove any ID in this table.

| ID | Location | Primary TS / Consumer References | Purpose / Contract Description |
|---|---|---|---|
| `#main` | `index.html` | `ts/lib.ts` | Main viewport container wrapping video, canvas, debug overlay |
| `#video` | `index.html` | `ts/lib.ts:196,737,1269,1333` | HTML5 `<video>` element receiving MSE H.264 stream |
| `#canvas` | `index.html` | `ts/lib.ts:89,197,738,1070,1270` | WebGL `<canvas>` for lower-latency or local preview line rendering |
| `#debug_overlay` | `index.html` | `ts/lib.ts:182,344,828,1268` | Pointer event debug telemetry panel container |
| `#settings` | `index.html` | `ts/lib.ts:147,164,171,328,900` | Slide-out settings glass panel element |
| `#handle` | `index.html` | `ts/lib.ts:149,161` | Drag handle / tab button for settings panel toggle |
| `#settings_scroll` | `index.html` | `index.html:33`, `style.css` | Scrollable container inside settings panel |
| `#conn_status` | `index.html` | `ts/lib.ts:1079` | Header connection status pill element |
| `#window` | `index.html` | `ts/lib.ts:128` | Window/Display capture select element |
| `#refresh` | `index.html` | `ts/lib.ts:244` | Refresh button for window capture list |
| `#enable_video` | `index.html` | `ts/lib.ts:29,194,332,406,414` | Video stream toggle checkbox |
| `#energysaving` | `index.html` | `ts/lib.ts:214,333,339,403,752` | Energy saving (black screen / no video) checkbox |
| `#stretch` | `index.html` | `ts/lib.ts:174,362` | Video stretch-to-fill container toggle checkbox |
| `#fullscreen` | `index.html` | `ts/lib.ts:1283` | Toggle fullscreen mode button |
| `#capture_cursor` | `index.html` | `ts/lib.ts:239,260` | Capture host desktop cursor toggle checkbox |
| `#aggressive_seeking` | `index.html` | `ts/lib.ts:189,1040` | Aggressive video seeking (lowest latency) checkbox |
| `#adaptive_quality` | `index.html` | `ts/lib.ts:223,251` | Adaptive video quality scaling toggle checkbox |
| `#scale_video` | `index.html` | `ts/lib.ts:134,240,286,298,315,1304` | Max video resolution scale range input slider |
| `#frame_rate` | `index.html` | `ts/lib.ts:129,137,233,241,272,285,308,1166` | Target frame rate range input slider |
| `#enable_mouse` | `index.html` | `ts/lib.ts:210,368` | Mouse pointer input toggle checkbox |
| `#enable_stylus` | `index.html` | `ts/lib.ts:211,370` | Pen/Stylus input toggle checkbox |
| `#enable_touch` | `index.html` | `ts/lib.ts:212,372` | Touch input toggle checkbox |
| `#uinput_support` | `index.html` | `ts/lib.ts:238,260` | uinput tablet driver support toggle checkbox |
| `#min_pressure` | `index.html` | `ts/lib.ts:135,234,287,321,508` | Minimum stylus pressure threshold slider |
| `#custom_input_areas` | `index.html` | `ts/lib.ts:245,348` | Trigger custom input region selection button |
| `#enable_custom_input_areas` | `index.html` | `ts/lib.ts:219,350,488,1019` | Enable custom input mapping region checkbox |
| `#client_name` | `index.html` | `ts/lib.ts:136,241,274,289,354` | Custom device/client identifier text input |
| `#displayoptions` | `index.html` | `index.html:198`, `style.css` | Container section for display option buttons |
| `#leftylabel` | `index.html` | `index.html:199`, `style.css` | Label for lefty panel position toggle |
| `#lefty` | `index.html` | `ts/lib.ts:162,327` | Lefty (left-side settings panel) checkbox |
| `#vanish` | `index.html` | `ts/lib.ts:170` | Hide settings panel & handle button |
| `#link_section` | `index.html` | `index.html:208`, `style.css` | Container section for link quality readout |
| `#link_quality` | `index.html` | `ts/lib.ts:1134` | Link quality status badge & indicator container |
| `#latency` | `index.html` | `ts/lib.ts:1137,1143,1146,1148` | Measured RTT latency output readout element |
| `#stats_section` | `index.html` | `index.html:217`, `style.css` | Container section for FPS stats |
| `#fps` | `index.html` | `ts/lib.ts:28,943` | Stream frame-rate output readout element |
| `#debug_section` | `index.html` | `index.html:222`, `style.css` | Container section for debug toggle |
| `#enable_debug_overlay` | `index.html` | `ts/lib.ts:179,343,788` | Toggle debug telemetry overlay checkbox |
| `#log_section` | `index.html` | `ts/lib.ts:67` | Log output container section |
| `#log` | `index.html` | `ts/lib.ts:25,69` | `<pre>` element for client log output |
| `#access_code` | `access_code.html` | `access_code.html:14`, `src/web.rs` | HTTP POST / login access code input field |
| `#connection_overlay` | `index.html` | `ts/lib.ts` (Stage 2 hook) | Fullscreen connection state overlay container |

---

## 4. Overlay State Map

Full-screen overlay state mappings for `#connection_overlay` driven by `ts/lib.ts` connection state transitions.

```
State Class                 Dot Color       Headline                       Subcopy / Details
─────────────────────────── ─────────────── ────────────────────────────── ──────────────────────────────────────────────────
conn-status--connecting     Violet Pulse    Connecting to Weylus Host      Establishing low-latency WebSockets & MediaStream…
conn-status--reconnecting   Amber Pulse     Reconnecting to Host...        Signal interrupted. Retrying (Attempt {N})…
conn-status--disconnected   Red Solid       Disconnected from Weylus       Connection closed. Please check host panel.
conn-status--no-signal      Muted Gray      No Display Stream              Connected, but video transmission is paused.
```

### 4.1 State Machine & Visibility Rules

1. **Initial Load / Connecting (`conn-status--connecting`):**
   - Overlay visible on page launch.
   - Text: *"Connecting to Weylus Host"*
   - Hidden automatically upon receiving `ConfigOk` message from server.

2. **Reconnecting (`conn-status--reconnecting`):**
   - Triggered by `on_disconnect()` when `reconnect_attempts > 0`.
   - Text: *"Reconnecting to Host..."* with live attempt count.
   - Remains visible over canvas/video until socket `onopen` and `ConfigOk`.

3. **Disconnected (`conn-status--disconnected`):**
   - Triggered on unrecoverable socket errors or host termination.
   - Text: *"Disconnected from Weylus"*
   - Actionable retry button shown inside overlay card.

4. **No-Signal (`conn-status--no-signal`):**
   - Triggered when WebSocket is open but video is paused or disabled by user settings.
   - Background canvas remains interactive for stylus drawing if canvas mode is enabled.

---

## 5. Font & Brand-mark Manifest

Weylus is designed for local offline LAN use (tablets without active internet). All fonts and brand mark glyph assets must be self-hosted in `www/static/fonts/`.

### 5.1 `@font-face` Declarations

```css
/* ── Geist Sans (UI & Headings) ── */
@font-face {
  font-family: 'Geist';
  src: url('fonts/Geist-Regular.woff2') format('woff2');
  font-weight: 400;
  font-style: normal;
  font-display: swap;
}

@font-face {
  font-family: 'Geist';
  src: url('fonts/Geist-Medium.woff2') format('woff2');
  font-weight: 500;
  font-style: normal;
  font-display: swap;
}

@font-face {
  font-family: 'Geist';
  src: url('fonts/Geist-SemiBold.woff2') format('woff2');
  font-weight: 600;
  font-style: normal;
  font-display: swap;
}

/* ── Geist Mono (Gauges, FPS, Latency, Log) ── */
@font-face {
  font-family: 'Geist Mono';
  src: url('fonts/GeistMono-Regular.woff2') format('woff2');
  font-weight: 400;
  font-style: normal;
  font-display: swap;
}

@font-face {
  font-family: 'Geist Mono';
  src: url('fonts/GeistMono-Medium.woff2') format('woff2');
  font-weight: 500;
  font-style: normal;
  font-display: swap;
}

/* ── Weylus Brand Mark (Subset Nerd Font U+EEF8 nf-fa-dragon) ── */
@font-face {
  font-family: 'WeylusMark';
  src: url('fonts/weylus-mark.woff2') format('woff2');
  font-weight: 400;
  font-style: normal;
  font-display: block;
}
```

### 5.2 Brand Mark Spec

- **Glyph Target:** Nerd Fonts FontAwesome Dragon (`nf-fa-dragon`, Codepoint **`U+EEF8`**).
- **Web Icon Class:**
  ```css
  .weylus-mark {
    font-family: 'WeylusMark', sans-serif;
    font-style: normal;
    font-weight: normal;
    line-height: 1;
    display: inline-block;
    color: var(--accent);
  }
  ```
- **Web Asset File:** `www/static/fonts/weylus-mark.woff2` (Single-glyph subset font).
- **Native FLTK Asset File:** `www/static/weylus-mark.png` (Transparent PNG of the dragon mark rendered in `#6d5cff` accent color for FLTK native desktop window header in `src/gui.rs`).
- **License Notice:** Geist Sans and Geist Mono are licensed under the SIL Open Font License (OFL 1.1). Fonts are bundled locally in `www/static/fonts/`.

---

## 6. Contract Verification Checklist

- [x] All 12 CSS color tokens specified in prompt (`#0b0b0f`, `rgba(18,18,26,0.72)`, `rgba(255,255,255,0.08)`, `#6d5cff`, `#8577ff`, `rgba(109,92,255,0.15)`, `#f4f4f8`, `#9a9aa6`, `#55555f`, `#22c55e`, `#f59e0b`, `#ef4444`).
- [x] 100% of DOM IDs from `ts/lib.ts`, `index.html`, and `access_code.html` mapped and preserved.
- [x] Markup skeletons provided for all 12 core component patterns.
- [x] Overlay state map defined for all 4 connection status classes.
- [x] Self-hosted font and brand-mark manifest complete.
