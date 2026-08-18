# CONTEXT — deps/

> Shell build system that clones, patches, and compiles ffmpeg + x264 (+ nv-codec-headers, libva on Linux) from source into `dist_<os>/`, which the C layer and build.rs link against. Part of Weylus — see /AGENTS.md and /BUILD-SPEC.md.

## What's here
- `build.sh` — entry point (invoked by build.rs). Detects HOST_OS/TARGET_OS, sets per-target configure flags, calls `download.sh` then `x264.sh` / `nv-codec-headers.sh` / `libva.sh` / `ffmpeg.sh`. On Windows-native it also copies `lib*.a` → `*.lib` (and `libx264.lib`→`x264.lib`) so MSVC linker finds them.
- `download.sh` — clones each repo at the pinned commit (`--filter=blob:none`) and, on Windows-native, applies the `.patch` files idempotently.
- `refs.sh` — source of truth: dep git URLs + the branch/tag/ref to pin (x264 stable, FFmpeg n8.0, nv-codec-headers HEAD, libva 2.23.0).
- `hashes.sh` — **generated**, do not edit. Resolved commit hashes for each ref (the actual pins).
- `update_hashes.sh` — `git ls-remote` resolves `refs.sh` → rewrites `hashes.sh`. Run after editing refs.
- `x264.sh` / `ffmpeg.sh` / `nv-codec-headers.sh` / `libva.sh` — per-dep configure+make+install into `$DIST`.
- `awk.patch` — **mandatory on Windows-native**: replaces ffmpeg's inline awk dep-scanning with `msvc_dep.awk` (the inline one breaks under MSVC `cl`).
- `command_limit.patch` — uses GNU-make `$(file >...)` for the archive object list to dodge Windows command-length limits. Now often obsolete (n8.0 has native RESPONSE_FILES) — applied only if it still applies.
- `clean.sh` (git clean+reset each dep dir) / `clean_all.sh` (`rm -rf` dep sources + `dist*`).
- `dist_windows/` — checked-in built artifacts for Windows (`lib/*.a` + `*.lib`, `include/`, `pkgconfig/`). `ffmpeg/` `x264/` `nv-codec-headers/` — cloned source trees.

## How it fits
build.rs (unless the `ffmpeg-system` feature is set) runs `clean.sh` then `build.sh` with `DIST=deps/dist_<os>` **before** compiling the C layer, then adds `dist_<os>/lib` to the link search path and links avcodec/avformat/avfilter/avutil/swscale/swresample/avdevice/x264. If `dist_<os>/` already exists, `build_ffmpeg` returns early (no rebuild). Everything is bash — Windows needs an MSYS2/Git-bash `bash` on PATH.

## Gotchas & conventions
- Must run before `cargo build` on a fresh machine; needs bash + a working ffmpeg toolchain (Windows-native: MSVC `cl` + MSYS2 tools). See the "Windows native build" memory note.
- Deps are commit-pinned via `hashes.sh` (generated) — edit `refs.sh` then `./update_hashes.sh`, never hand-edit `hashes.sh`.
- `awk.patch` is required on Windows; `command_limit.patch` is best-effort (skipped if obsolete). Patches apply idempotently (checked with `git apply --check`/`--reverse`).
- ffmpeg configure flags in `build.sh` must stay in sync with the `HAS_*` defines in build.rs / `lib/encode_video.c`.
- On Windows, build.rs normalizes the verbatim `\\?\` DIST path to forward slashes (MSVC/MSYS tools choke otherwise).

## When you change this
- Bump a dep: edit `refs.sh` → `./update_hashes.sh` → `./clean_all.sh` → rebuild (`cargo build` re-runs build.sh).
- Change encoder features: update the `FFMPEG_EXTRA_ARGS` in `build.sh` AND the `HAS_*`/link libs in build.rs.
- Force a clean rebuild: delete `dist_<os>/` (or `./clean_all.sh`) so build.rs doesn't short-circuit.
