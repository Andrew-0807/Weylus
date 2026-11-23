# 0001: Create the virtual display device node during install

Date: 2026-11-23

## Context

MTT VDD is a root-enumerated driver. `pnputil /add-driver /install` stages the package and binds
existing devices, but no hardware announces `Root\MttVDD`, so a clean PC ends with no device and no
control pipe. A PC can also hold a disabled node, where creating another would add a duplicate
virtual adapter.

## Decision

The elevated install step in `desktop/src-tauri/src/commands.rs` manages the device node:

1. It reads the `Root\MttVDD` nodes through SetupAPI, including nodes that are not present.
2. It keeps a started node, enables a stopped node, or creates a node when none exists.
3. It creates the node with `SetupDiCreateDeviceInfo`, `DIF_REGISTERDEVICE`, and
   `UpdateDriverForPlugAndPlayDevicesW`, called from PowerShell `Add-Type`. This adds no dependency.
4. It reports success only after `\\.\pipe\MTTVirtualDisplayPipe` opens, or asks for a restart.

Uninstall removes every matching node before it deletes the driver package.

## Consequences

You get a working display from one install action, with no bundled `devcon` or `nefconw` binary.
The install depends on Windows PowerShell 5.1 and its C# compiler. An unreadable device state stops
the install, because treating it as "no device" could create a duplicate.
