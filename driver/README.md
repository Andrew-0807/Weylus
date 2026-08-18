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

The desktop panel installs it for you: **Settings → Install driver**. That copies the bundled
`MttVDD.inf`/`.cat`/`.dll` (staged into the installer under `resources/driver/`), seeds
`C:\VirtualDisplayDriver\vdd_settings.xml`, and runs `pnputil /add-driver` **elevated** (a UAC
prompt appears — the tray agent itself stays non-elevated). Manual equivalent:

```
pnputil /add-driver <path>\MttVDD.inf /install
```

> Requires the Microsoft Visual C++ Redistributable (the driver DLL links against it).

The virtual monitor then appears automatically in the tablet's capture dropdown via the existing
capturable path — no other setup.

## How Weylus talks to it

`src/virtual_display/idd_ipc.rs` speaks the driver's named pipe `\\.\pipe\MTTVirtualDisplayPipe`:
a bare **UTF-16LE** command string, no terminator, no length prefix. Relevant commands:

- `SETDISPLAYCOUNT <n>` — set the number of active virtual monitors (`enable` uses `1`).
- `RELOAD_DRIVER` — re-read `C:\VirtualDisplayDriver\vdd_settings.xml` (advertised resolutions).

The live active mode is then set with `ChangeDisplaySettingsExW` on the virtual GDI device.
See `src/virtual_display/CONTEXT.md` for the wire details and known driver quirks.
