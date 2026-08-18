# Android shell — native chrome design

Inherits the web client's shipped design system (`www/static/style.css`). The native
chrome (launcher icon, cold-start window, connecting screen, dialogs) must feel like the
same product as the WebView it hosts — not stock Android.

## Aesthetic register
premium-technical, dark. Reason: the hosted web UI is a dark glass control surface; native
chrome that flashes around it has to match or it reads as two different apps.

## Primary color
`#6d5cff` ("Electric Ink Violet"). Reason: established brand accent from `style.css`, not a
new choice. Hover `#8577ff`, active `#5b4be0`.

## Surfaces / type
Canvas `#0b0b0f`, panel `#12121a`, fg `#f4f4f8` / secondary `#9a9aa6`. Type: system sans
for the few native strings (Geist is web-only woff2; not worth bundling a ttf for ~4 labels).

## Motion level
subtle. Reason: native chrome shows for ~1s; an indeterminate accent-tinted spinner is the
only motion. No cinematics on a tool.

## Key decisions
- Zero new dependencies (keeps CONTEXT.md D1): framework `Theme.Material` + custom drawables, no androidx.
- Kill the white cold-start flash: dark `windowBackground` + dark WebView background.
- Branded connecting overlay replaces the blank load state (the biggest "2010" tell).
- Adaptive launcher icon = the Weylus mark on `#12121a`, replacing the stock compass.
- Dialogs re-themed dark/violet with a 14px rounded panel; address prompt gets a real layout.
