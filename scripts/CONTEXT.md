# CONTEXT — scripts/

> One-off build/asset helper scripts. Part of Weylus — see /AGENTS.md and /BUILD-SPEC.md.

## What's here
- `generate_dragon_mark.py` — Pillow (PIL) script that draws the stylized dragon/wyvern brand mark and writes `www/static/weylus-mark.png` (128×128 transparent PNG, accent violet `#6d5cff`).

## How it fits
Regenerates a static brand asset consumed by the web client; not part of the app build or runtime.

## Gotchas & conventions
- Requires `Pillow`. Run from the repo root — output paths (`www/static/...`) are relative.
