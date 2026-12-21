# 0014: Opt-in auto-connect per device

Date: 2026-12-21

## Context

The device watcher tunnelled, installed and launched the shell on every adb device the moment it
reached the `device` state, including phones you never meant to use with Weylus. An unknown
device got the Drawing role without being asked.

## Decision

- `Profile` gains `auto_connect: bool`. The watcher connects a device on plug-in only when its
  saved Profile has it on.
- A device with no Profile gets nothing. The panel shows the first-contact prompt, and picking a
  role saves the Profile with `auto_connect` off, starts the server and opens the shell once.
- A known device with it off emits `DeviceEvent::Waiting` and gets nothing until you press
  **open app** or turn the toggle on in the profile editor.
- A profile file without the field loads with `auto_connect` on (serde default), so devices set
  up before this change keep connecting on plug-in.

## Consequences

- Plugging in a new device no longer installs or launches anything on it.
- Zero-touch connect is now one toggle per device instead of the default.
- Profile JSON always serializes `auto_connect`. Older builds ignore the unknown field.
