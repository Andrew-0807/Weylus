# 0006: Remember the virtual display position

Date: 2026-11-23

## Context

A detached virtual display reports no desktop position, so `idd_ipc::enable` placed it to the
right of the real desktop at `y = 0` every time. Any arrangement the user made in Windows display
settings was lost on each off/on cycle, and on each mode change that restarts the device.

## Decision

Before detaching the display, and before a mode change that can restart the device, `idd_ipc`
writes its desktop rectangle to `<config>/weylus/virtual_display_position.json` as
`[left, top, right, bottom]`. `enable` attaches the display at that spot. The primary monitor's
top-left is always the desktop origin, so the rectangle is relative to the primary. A display that
sat left of or above the primary keeps its touching edge when its new mode has a different size.
Without a saved file, `enable` falls back to the right edge of the real desktop.

## Consequences

- An off/on cycle and a mode change both keep the user's arrangement.
- Rearranging the primary or real monitors can leave the saved spot detached from them. Windows
  then compacts the layout itself.
- A display the user disconnects through Windows Settings, not Weylus, saves no new spot.
