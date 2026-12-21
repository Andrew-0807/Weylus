// Hide the console window on Windows in release (tray-only agent — D3).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! Weylus desktop agent: tray-first, no window at launch (D3). The tray icon
//! IS the app. Right-click menu: Open · Start/Stop · Quit. The full control
//! panel window is created hidden and only shown on demand.

mod commands;

use commands::{device_snapshot, AppState, SharedState};
use tauri::{
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::{MouseButton, TrayIconBuilder, TrayIconEvent},
    Emitter, Manager,
};
use tauri_plugin_autostart::MacosLauncher;
use weylus::transport::watcher::{DeviceEvent, DeviceWatcher, WatcherConfig};

/// Show + focus the on-demand control panel window.
fn show_panel(app: &tauri::AppHandle) {
    if let Some(w) = app.get_webview_window("panel") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_skip_taskbar(false);
        let _ = w.set_focus();
    }
}

/// Centralized tray & menu event handler.
fn handle_tray_menu_event(app: &tauri::AppHandle, id: &str) {
    match id {
        "open" => show_panel(app),
        "start" => {
            let result = commands::start_server(app.state::<SharedState>());
            let running = result.as_ref().is_ok_and(|s| s.running);
            let _ = app.emit("server-status-changed", running);
            if let Err(e) = result {
                let _ = app.emit("server-error", e);
                show_panel(app);
            }
        }
        "stop" => {
            let running = commands::stop_server(app.state::<SharedState>()).running;
            let _ = app.emit("server-status-changed", running);
        }
        "quit" => {
            let _ = commands::stop_server(app.state::<SharedState>());
            std::process::exit(0);
        }
        _ => {}
    }
}

fn main() {
    std::panic::set_hook(Box::new(|info| {
        let msg = format!(
            "Weylus desktop panic: {}\n{}\n",
            info,
            std::backtrace::Backtrace::force_capture()
        );
        let path = weylus::config::config_dir()
            .unwrap_or_default()
            .join("weylus-desktop-panic.log");
        // Appends: the first panic poisons the state lock, and later panics would overwrite it.
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = f.write_all(msg.as_bytes());
        }
        eprintln!("{}", msg);
    }));

    tauri::Builder::default()
        // Single instance (must be the first plugin): a second launch — from the
        // installer, autostart, or a double-click — just surfaces the running
        // agent's panel instead of spawning another tray icon + server.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            show_panel(app);
        }))
        // Auto-start on login (D3/D13). The installer also sets this; the
        // plugin keeps it in sync and lets the panel toggle it.
        .plugin(tauri_plugin_autostart::init(
            MacosLauncher::LaunchAgent,
            Some(vec!["--minimized"]),
        ))
        .manage(AppState::default())
        .on_menu_event(|app, event| {
            handle_tray_menu_event(app, event.id().as_ref());
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_status,
            commands::start_server,
            commands::stop_server,
            commands::set_access_code,
            commands::get_profile,
            commands::get_panel_size,
            commands::set_profile,
            commands::get_quality,
            commands::set_quality,
            commands::set_virtual_display,
            commands::get_virtual_display,
            commands::list_devices,
            commands::resolve_new_device,
            commands::set_auto_connect,
            commands::open_device_app,
            commands::apply_profile,
            commands::get_web_port,
            commands::set_web_port,
            commands::get_start_minimized,
            commands::set_start_minimized,
            commands::install_apk,
            commands::uninstall_apk,
            commands::install_driver,
            commands::uninstall_driver,
            commands::get_auto_start,
            commands::set_auto_start,
            commands::get_launch_on_login,
            commands::set_launch_on_login,
            commands::get_barrier_status,
            commands::list_monitors,
        ])
        .setup(|app| {
            // Here, not in main: a second launch exits before setup and must not rotate the log.
            if let Some(dir) = weylus::config::config_dir() {
                if let Err(e) = weylus::log::setup_file_logging(&dir) {
                    eprintln!("Failed to open the log file: {e}");
                }
            }

            let handle = app.handle().clone();
            app.state::<SharedState>().set_app(handle.clone());

            // Point the core's adb calls at our bundled adb sidecar (resources/adb/adb.exe) so a
            // clean machine with no platform-tools installed still gets device detection/install.
            // Must run before the watcher (below) spawns adb. Falls back to PATH if unbundled (dev).
            if let Ok(adb) = app.path().resolve(
                "resources/adb/adb.exe",
                tauri::path::BaseDirectory::Resource,
            ) {
                if adb.exists() {
                    std::env::set_var("WEYLUS_ADB", &adb);
                }
            }

            // ── Auto-start the server (D3/D5) ────────────────────────────────
            // Honor `auto_start` so a plugged-in tablet connects with zero clicks.
            // Must run before the watcher below, which auto-launches the tablet
            // shell against this port the instant a device is seen (including any
            // already connected at launch) — the server has to be listening first.
            if app.state::<SharedState>().auto_start() {
                if let Err(e) = commands::start_server(app.state::<SharedState>()) {
                    eprintln!("auto_start: failed to start Weylus server: {e}");
                }
            }

            // ── Tray menu ────────────────────────────────────────────────────
            let open = MenuItem::with_id(app, "open", "Open control panel", true, None::<&str>)?;
            let start = MenuItem::with_id(app, "start", "Start server", true, None::<&str>)?;
            let stop = MenuItem::with_id(app, "stop", "Stop server", true, None::<&str>)?;
            let sep = PredefinedMenuItem::separator(app)?;
            let quit = MenuItem::with_id(app, "quit", "Quit Weylus", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&open, &start, &stop, &sep, &quit])?;

            TrayIconBuilder::with_id("weylus-tray")
                .icon(app.default_window_icon().unwrap().clone())
                .tooltip("Weylus")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| {
                    handle_tray_menu_event(app, event.id().as_ref());
                })
                .on_tray_icon_event(|tray, event| {
                    // Left-click / double-click the tray icon → open the panel (common tray UX).
                    match event {
                        TrayIconEvent::Click {
                            button: MouseButton::Left,
                            ..
                        }
                        | TrayIconEvent::DoubleClick {
                            button: MouseButton::Left,
                            ..
                        } => {
                            show_panel(tray.app_handle());
                        }
                        _ => {}
                    }
                })
                .build(app)?;

            // ── Event-driven device detection (D8, task #3) ──────────────────
            // The watcher runs `adb track-devices` and auto-connects known/unknown
            // devices. On every transition we push a fresh `device-changed`
            // snapshot to the panel (no polling, no Refresh), plus a distinct
            // `new-device` event for first-contact so the UI raises the prompt.
            let web_port = app.state::<SharedState>().web_port_atomic();
            let access_code = app.state::<SharedState>().access_code.clone();
            // Resolve the bundled APK so zero-touch auto-install works in bundled
            // builds; stays None in dev (resource absent). Same resolver as the
            // install_apk command.
            let apk_path =
                commands::bundled_apk_path(app.handle()).map(|p| p.to_string_lossy().into_owned());
            let watcher = DeviceWatcher::start(
                WatcherConfig {
                    web_port,
                    access_code,
                    apk_path,
                },
                move |event| {
                    // Refresh the whole snapshot on any transition — cheap, and
                    // keeps the UI's device list authoritative (the snapshot carries each
                    // device's state, so `Unusable`/unauthorized devices show up here too).
                    let _ = handle.emit("device-changed", device_snapshot());
                    match event {
                        DeviceEvent::NewDevice { serial, label } => {
                            let _ = handle.emit("new-device", (serial, label));
                        }
                        DeviceEvent::AdbUnavailable => {
                            let _ = handle.emit("adb-unavailable", ());
                        }
                        _ => {}
                    }
                },
            );
            // Keep the watcher alive for the app's lifetime (drop = stop).
            app.manage(watcher);

            Ok(())
        })
        // Closing the panel window hides it instead of quitting — the agent
        // lives in the tray (D3).
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if window.label() == "panel" {
                    api.prevent_close();
                    let _ = window.set_skip_taskbar(true);
                    let _ = window.minimize();
                    let _ = window.hide();
                }
            }
        })
        .build(tauri::generate_context!())
        .expect("error while running Weylus desktop agent")
        .run(|app_handle, event| match event {
            tauri::RunEvent::Ready => {
                let forced_tray =
                    std::env::args().any(|arg| arg == "--minimized" || arg == "--tray");
                if !forced_tray && !app_handle.state::<SharedState>().start_minimized() {
                    show_panel(app_handle);
                } else if let Some(w) = app_handle.get_webview_window("panel") {
                    let _ = w.set_skip_taskbar(true);
                    let _ = w.minimize();
                }
            }
            _ => {}
        });
}
