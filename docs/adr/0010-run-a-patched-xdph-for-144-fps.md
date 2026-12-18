# 0010: Run a patched xdph for 144 fps

Date: 2026-12-18

## Context

xdph 1.5.0 waits at least 6 ms between frame copies (`std::clamp(MSTILNEXTREFRESH - 1.0, 6.0,
1000.0)` in `Screencopy.cpp`, still in upstream master as of 2026-12-15). At 144 Hz a frame lasts
6.94 ms, so any copy slower than about 0.94 ms misses the next frame. At 3000x2120 that always
happens: Hyprland drew 144 fps on WEYLUS-1 while PipeWire delivered exactly 72.0. No xdph setting
changes it. Separately, `screencopy:max_fps = 0` makes xdph advertise the output refresh in
millihertz (`max-framerate=144000/1`), and PipeWire format negotiation with Weylus fails.

## Decision

The dev machine runs xdph v1.5.0 with that floor lowered to 0
(`~/.local/lib/xdph-patched/xdph-6ms-floor.patch`). A user systemd drop-in,
`~/.config/systemd/user/xdg-desktop-portal-hyprland.service.d/patched.conf`, points `ExecStart`
at the patched binary. The system package is untouched. `xdph.conf` sets `max_fps = 144`, the
highest refresh streamed, never 0.

## Consequences

- 3000x2120@144 HEVC reaches the tablet at 142-145 fps (decoded 143-144), up from 69-71.
- Round-trip time rose from 2-9 ms to mostly 15-25 ms at double the frame rate. Not yet explained.
- A pacman update of xdph or Hyprland does not replace the patched binary. Rebuild it from the
  matching tag with the patch (steps in `~/.local/lib/xdph-patched/README`), or remove the drop-in
  to go back to the stock 72 fps portal.
- Other users of Weylus on Linux get 72 fps at 144 Hz until xdph upstream lowers the floor.
