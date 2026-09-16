# desktop/ — integration checklist

> **Reconciliation status (wired):** Items 1 & 2 are DONE — the root crate is a
> Cargo workspace exposing a `weylus` lib (`src/lib.rs`), the desktop crate
> depends on it via `path = "../.."`, and all command stubs now call the real
> core. Device detection (item below) is wired to the real `DeviceWatcher`.
> **Only D13 installer bundling (item 3) remains a genuine TODO** — it needs
> external signed binary artifacts that don't exist in this repo.

## 1. Link the core (make the stubs real) — DONE
`src-tauri/src/commands.rs` re-declares `Profile`/`Source`/`Input`/`VideoConfig`
and every command body is a stub. To wire it to the real core, the cleanest path:

1. Turn the root crate into a workspace and add a **library target** exposing
   `weylus::{weylus, config, profile, transport::adb, virtual_display}`
   (today the root crate is a bin; the modules aren't a public lib).
2. Add root `Cargo.toml` as `[workspace]` with members `[".", "desktop/src-tauri"]`
   (this crate is intentionally NOT a workspace member yet — see its Cargo.toml).
3. In `commands.rs`, delete the mirrored types and `use weylus::profile::*`, then
   replace each `// ponytail:` stub with the named call:
   - `start_server`  → `weylus::weylus::Weylus::start(&config, cb)` (mirror the
     start path in `src/gui.rs::toggle_server`: build URL via `detect_local_ip` +
     `config.web_port`, `config::write_config`).
   - `stop_server`   → `Weylus::stop()`.
   - `set_access_code` → `config.access_code` + `config::write_config`.
   - `get_profile` / `set_profile` → `profile::ProfileStore::load/save`.
   - `set_quality`   → `config.usb_link` + active device `Profile.video`.
   - `set_virtual_display` → `virtual_display::enable(&VirtualDisplayConfig)` /
     `virtual_display::disable()` (`src/virtual_display/idd_ipc.rs`); `get_virtual_display`
     → `virtual_display::is_enabled()`. The off state persists in the Windows registry, so
     the toggle reads it on mount instead of assuming off.
   - `list_devices`  → `adb::list_devices()` + `ProfileStore::exists(serial)`.

   The `Weylus` handle + `Config` are process-global state — hold them in
   `AppState` (already the `SharedState` mutex) instead of the placeholder fields.

## 2. Event-driven device detection (task #3, D8) — DONE
`main.rs setup()` now starts the real `DeviceWatcher` (kept alive via
`app.manage(watcher)`; drop = stop). Its `on_event` callback pushes a fresh
`device-changed` snapshot on every transition and a distinct `new-device`
`(serial, label)` event on first contact. **No polling, no Refresh command.**
The first-contact prompt calls the new `resolve_new_device` command, which
persists the chosen Profile AND re-launches the shell in that role via
`watcher::resolve_new_device`.

## 3. Installer (D13) — bundle driver + APK — **TODO (needs external artifacts)**
> This is the ONE deliberately-deferred item. It requires signed binaries that
> don't live in this repo, so it is left as a real TODO rather than faked.
`tauri.conf.json` has `bundle.resources: []` and `targets: ["msi","nsis"]`.
Still TODO:
`tauri.conf.json` is configured for `msi` + `nsis` with autostart (the
`tauri-plugin-autostart` plugin + `LaunchAgent`). Still TODO:
- Add the **signed virtual-display-rs driver** to `bundle.resources` and run its
  installer from a Tauri setup hook / NSIS custom section.
- Add the **`com.weylus.shell` APK** to `bundle.resources`; the auto-`adb install`
  flow (task #13) reads it from the resource dir when `pm list packages` shows
  it missing.
- Code-signing cert for the MSI (release only).

## 4. Fonts / assets
`public/weylus-mark.png` and `public/fonts/*.woff2` were copied from
`www/static` so the panel is offline + matches the web client. If those assets
are regenerated, re-copy (or symlink at build time).

## 5. Design tokens
`src/styles.css :root` mirrors `www/static/style.css` token values (single
source per surface). If the web tokens change, mirror them here — a divergence
between the two `:root` blocks is the only way the surfaces drift.

## 6. Launch entry
Decide whether the old FLTK `gui.rs` path is removed or kept behind a flag. This
app is the replacement PC agent; the root binary's `--no-gui`/GUI branch is
untouched by task #8.
