# 0004: Apply settings to the running stream

Date: 2026-11-23

## Context

You can change a device profile from the desktop panel or from the tablet while it streams. The
wire protocol had no way to save tablet settings, and the desktop only used a profile at launch.

## Decision

- The desktop saves the profile and relaunches the foreground shell with a new URL. The shell
  reloads only when the URL changes.
- The tablet reloads itself with new URL parameters and sends `ClientSettings` to the host.
- The host saves `ClientSettings` only from a loopback peer, which covers the USB reverse tunnel.
  LAN peers are refused because the serial they send is unauthenticated.
- URLs match the virtual display by kind, because Windows renumbers it when the device restarts.
- Only the last client to leave re-arms the cursor barrier, because a reload overlaps two sockets.

## Consequences

- A change causes a short reconnect instead of an in-place encoder update.
- Settings changed from a LAN tablet apply to that session and do not reach the desktop profile.
- A resolution new to the driver restarts the virtual display and can raise one UAC prompt.
