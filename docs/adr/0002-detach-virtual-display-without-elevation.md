# 0002: Turn the virtual display off by detaching it from the desktop

Date: 2026-11-23

## Context

`disable()` disabled the `Root\MttVDD` device node with `pnputil`, and `enable()` re-enabled it.
A standard user cannot do either, so every routine off/on and every USB plug-in raised a UAC
prompt. `set_active_mode` also advertised a mode (which restarts the device) before it checked
that a display was attached, so it re-enabled a display the user had turned off.

## Decision

1. `disable()` detaches the display source with `ChangeDisplaySettingsExW` (zero size,
   `CDS_UPDATEREGISTRY`). `enable()` re-attaches it. Neither needs elevation.
2. Elevation stays for install, uninstall, and a device that PnP reports as disabled or missing.
3. `is_enabled()` reads the desktop attach state only.
4. `set_active_mode` returns early unless a virtual display is attached.
5. A client refresh rate the driver does not list is advertised in `vdd_settings.xml`. If the
   file cannot confirm it, the nearest listed rate applies.
6. `query_mtt_device` reads `Win32_PnPEntity.ConfigManagerErrorCode` through PowerShell, so the
   result does not depend on the Windows display language.

## Consequences

A detached display stays plugged, so the cursor barrier and the capture list (both built from
attached outputs) see no virtual monitor until `enable()` runs. Advertising a new mode still
restarts the device, which can prompt UAC on a non-admin account. Each device query starts
PowerShell, so it runs only when no virtual display source exists.
