# CONTEXT — driver/

> The Windows virtual-display driver Weylus drives (it ships none of its own). Part of Weylus — see /AGENTS.md and /BUILD-SPEC.md.

## What's here
- `README.md` — the detail: why Weylus reuses the signed **MTT VDD** Indirect Display Driver, install steps (bundled + `pnputil`, in-app), and the named-pipe control protocol. Read it for specifics.

## How it fits
Weylus streams *any* attached monitor, so a virtual monitor created by the driver appears automatically in the capture dropdown. The Rust side that talks to the driver lives in `src/virtual_display/`.

## Gotchas & conventions
- **Control path:** `src/virtual_display/idd_ipc.rs` over the named pipe `\\.\pipe\MTTVirtualDisplayPipe` — a bare **UTF-16LE** command string (no terminator/length prefix): `SETDISPLAYCOUNT <n>`, `RELOAD_DRIVER`. Advertised modes live in `C:\VirtualDisplayDriver\vdd_settings.xml`.
- Weylus does not build/sign a driver; it bundles MTT VDD's signed `MttVDD.inf`/`.cat`/`.dll` (MIT) and installs via `pnputil` elevated in-app.
- `SETDISPLAYCOUNT 0` is unreliable (driver treats 0 as invalid) — see the `disable()` note in `idd_ipc.rs`.
