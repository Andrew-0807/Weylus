# 0003: Verify the elevated script by hash

Date: 2026-11-23

## Context

Driver install, uninstall, and PnP enable ran `powershell -File <temp>.ps1` with `-Verb RunAs`.
The file sat at a name derived from the process ID in the user-writable temp folder, so a
same-user process could replace it between the write and the elevated run. The elevated
transcript log had the same exposure: an elevated write could follow a planted symlink.

## Decision

1. `src/virtual_display/elevate.rs` is the only elevation launcher. The Tauri panel and
   `idd_ipc.rs` both call `elevate::run`.
2. The script and log get random names and are created with `create_new`.
3. The elevated process runs an inline `-EncodedCommand` bootstrap. It reads the script bytes once,
   compares their SHA-256 with the hash embedded in the bootstrap, exits 1 on a mismatch, and runs a
   scriptblock built from those same bytes.
4. The verified script opens the log with `FileShare.None`, then exits 1 if the path is a reparse
   point. Nothing else runs in that case.
5. `sha2` is a new dependency of the core crate (Windows only). It is already in the lock file.
6. Elevation stays per operation (`-Verb RunAs`). The UAC decline code 1223 still maps to cancelled.

## Consequences

- A swapped script does not run. The user sees a generic failure, because the hidden elevated
  process has no console.
- A hard link planted as the log is not detected.
- The transcript is UTF-8. `decode_log` also accepts UTF-16LE.
