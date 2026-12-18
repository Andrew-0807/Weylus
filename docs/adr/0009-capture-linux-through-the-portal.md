# 0009: Capture on Linux through the ScreenCast portal, Hyprland only

Date: 2026-12-18

## Context

On Wayland, Weylus can capture either through xdg-desktop-portal ScreenCast (PipeWire) or by
talking to the compositor's own copy protocols (wlr-screencopy, ext-image-copy-capture). Direct
capture would avoid the portal's frame scheduling, which caps a 144 Hz output at 72 fps (see
ADR 0010), but it skips the user's consent prompt.

## Decision

Linux capture goes only through the portal: `ashpd` opens the session, `pipewiresrc` takes the
DMA-BUF, and GStreamer encodes. The only supported compositor is Hyprland with
xdg-desktop-portal-hyprland (xdph). X11 and other compositors are out of scope for now. A restore
token in `~/.config/weylus/portal_token*` reconnects later sessions without the picker.

## Consequences

- The user approves capture once, in the portal picker. Weylus never bypasses it, and never
  edits the PermissionStore to grant itself access.
- Frame rate, formats and pacing are whatever xdph delivers. Its bugs become our bugs (ADR 0010).
- Supporting another compositor means testing its portal, not adding a capture backend.
