# Weylus virtual display — Windows driver

Weylus does **not** build or sign its own display driver. It drives the signed, MIT-licensed
**MTT VDD** Indirect Display Driver:

**[VirtualDrivers/Virtual-Display-Driver](https://github.com/VirtualDrivers/Virtual-Display-Driver)**
(SignPath-signed IddCx driver — `MttVDD.inf` / `.cat` / `.dll`).

## Why not our own driver

A correct WDDM/IddCx driver needs the full IddCx callback surface, a swapchain-drain thread,
and — for distribution — an EV code-signing cert plus Microsoft attestation. MTT VDD already
ships signed prebuilt binaries, so Weylus reuses it and supports **custom modes** (e.g.
2560×1440@90) with no fixed-EDID pixelation ceiling.

## Install

To install the driver, open the desktop panel and select **Settings → Install driver**. After one
UAC prompt, the elevated step:

1. Seeds `C:\VirtualDisplayDriver\vdd_settings.xml`.
2. Stages the bundled `MttVDD.inf`/`.cat`/`.dll` with `pnputil /add-driver /install`.
3. Applies one device action to hardware ID `Root\MttVDD`: keeps a started node, enables a stopped
   node, or creates a node when none exists. It never creates a second node.

The panel reports success only after `\\.\pipe\MTTVirtualDisplayPipe` opens, or asks you to restart
Windows when PnP requires it. **Uninstall** removes the device node, then the driver package.

`pnputil /add-driver` alone is not a complete manual install, because it never creates the
root-enumerated device.

The driver DLL imports the Universal CRT (`api-ms-win-crt-*`), which Windows 10 and later include.
It does not import `vcruntime140` or `msvcp140`, so it needs no Visual C++ Redistributable.

The virtual monitor appears in the tablet's capture dropdown through the capturable path.

## How Weylus talks to it

`src/virtual_display/idd_ipc.rs` speaks the driver's named pipe `\\.\pipe\MTTVirtualDisplayPipe`:
a bare **UTF-16LE** command string, no terminator, no length prefix. Relevant commands:

- `SETDISPLAYCOUNT <n>` — set the number of active virtual monitors (`enable` uses `1`).
- `RELOAD_DRIVER` — re-read `C:\VirtualDisplayDriver\vdd_settings.xml` (advertised resolutions).

The live active mode is then set with `ChangeDisplaySettingsExW` on the virtual GDI device.
See `src/virtual_display/CONTEXT.md` for the wire details and known driver quirks.
