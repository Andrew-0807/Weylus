# Design: Weylus

The locked system for every Weylus surface. Every Hallmark run reads this first, and surfaces share it. Change it on purpose: the file is the rule. It replaces the earlier "Luminous Glass" system (frosted glass, Geist, blue #2f6bff), which the owner retired.

## System
- Genre: modern-minimal
- Shape of the first surface: app screen (the desktop control panel, `desktop/src`)
- Theme: Ultraviolet: lavender paper or a violet-black night, Outfit set lowercase over Onest, hairline pills, one saturated violet in two strengths
- Axes: light/geometric-sans/cool · posture: committed
- Colour follows the OS: the lavender colourway in light mode, the night colourway under `prefers-color-scheme: dark`. Windows and Linux render the same.

## Tokens
`desktop/src/tokens.css` is the source of truth; the night colourway and `--color-accent-text` live at the top of `desktop/src/styles.css`.
```css
:root {
  --color-paper: oklch(95% 0.02 300);  --color-paper-2: oklch(92% 0.03 300);  --color-paper-3: oklch(89% 0.035 300);
  --color-ink: oklch(18% 0.02 300);  --color-ink-2: oklch(28% 0.03 300);  --color-muted: oklch(46% 0.05 300);
  --color-rule: oklch(84% 0.04 300);  --color-rule-2: oklch(70% 0.08 295);
  --color-accent: oklch(50% 0.25 290);  --color-accent-deep: oklch(43% 0.22 290);  --color-accent-ink: oklch(97% 0.01 300);
  --color-focus: oklch(50% 0.25 290);  --color-accent-text: var(--color-accent);  /* night: oklch(74% 0.16 292) */
  --font-display: "Outfit", ui-sans-serif, system-ui, sans-serif;  --font-body: "Onest", ui-sans-serif, sans-serif;
  --radius-card: 16px;  --radius-pill: 999px;  --rule-hair: 1px;  --shadow-card: 0 1px 2px oklch(18% 0.02 300 / 0.06);
}
```
The spacing scale, the type scale (app range, 1.2 ratio), the easings and the durations are the scaffold's and live in `tokens.css`.

## Type
- Outfit 500, lowercase, for headings, tabs, buttons and pills; Outfit 300 for the one large state word.
- Onest 400, sentence case, for row labels, help text and prose. Proper nouns (device names) keep their case.
- Fonts are bundled as variable woff2 files (`desktop/public/fonts`, OFL); nothing loads from the network.

## Surfaces
- One raised surface per screen at most (`--color-paper-2`, 16px radius): on the panel it is the stream line.
- Everything else is hairline rows (`--color-rule`) under a lowercase section head. No cards, no boxes inside boxes, no blur, no glow, no gradient.

## Controls
- Primary: violet fill, pill, 36px tall, one per screen.
- Secondary: 1.5px inset ring of `--color-rule-2`, same radius and height. Destructive: the same ring in `--color-error`.
- Choices among a few: pill segments over native radios, checked fills violet. Switches: 44×26 pills that fill violet.
- Inputs: pills with a 1.5px `--color-muted` ring; the focus ring is an instant 2px `--color-focus` outline.
- Every async action shows that it is working and reports failure on the shared notice line.

## Motion
- Character: brisk. Colour transitions at `--dur-micro`, the switch thumb at `--dur-short`; no reveals. Under reduced motion everything ends at once.

## Not yet migrated
- The tablet web client (`www/`, `ts/`) and the FLTK fallback panel (`src/gui.rs`) still use the retired system and need their own pass onto this one.

## Exports
`desktop/src/tokens.css`. Tailwind, DTCG or shadcn blocks are added here on request.
