#![cfg_attr(feature = "bench", feature(test))]

#[cfg(feature = "bench")]
extern crate test;

use clap::CommandFactory;
use clap_complete::generate;
#[cfg(unix)]
use signal_hook::iterator::Signals;
#[cfg(unix)]
use signal_hook::{consts::TERM_SIGNALS, low_level::signal_name};
#[allow(unused_imports)]
use tracing::{error, info, warn};

use std::sync::mpsc;

// The core now lives in the `weylus` lib (src/lib.rs); this bin is a thin
// front-end over it.
use weylus::config::{get_config, Config};
use weylus::{log, web};

fn main() {
    #[cfg(target_os = "windows")]
    {
        weylus::capturable::captrs_capture::enable_dpi_awareness();
    }

    let (sender, _receiver) = mpsc::sync_channel::<String>(100);

    log::setup_logging(sender);

    let conf = get_config().unwrap_or_else(|err| {
        error!("{err}. Fix or delete the file, then start Weylus again.");
        std::process::exit(1);
    });

    if let Some(shell) = conf.completions {
        generate(
            shell,
            &mut Config::command(),
            "weylus",
            &mut std::io::stdout(),
        );
        return;
    }

    if conf.print_index_html {
        print!("{}", web::INDEX_HTML);
        return;
    }
    if conf.print_access_html {
        print!("{}", web::ACCESS_HTML);
        return;
    }
    if conf.print_style_css {
        print!("{}", web::STYLE_CSS);
        return;
    }
    if conf.print_lib_js {
        print!("{}", web::LIB_JS);
        return;
    }

    #[cfg(target_os = "linux")]
    {
        if let Err(err) = gstreamer::init() {
            error!(
                "Failed to initialize gstreamer, screen capturing will most likely not work \
                 on Wayland: {}",
                err
            );
        }
    }

    // The FLTK control panel was replaced by the Tauri desktop app, which drives
    // the server through the lib directly. This binary is now always the headless
    // server (the former `--no-gui` path); `no_gui` still gates the tablet-driven
    // calibration overlay via websocket.rs.
    {
        let mut weylus = weylus::weylus::Weylus::new();
        // If start() fails (most commonly the web port is already bound by a stale/crashed
        // instance) bail out with a nonzero exit instead of parking forever. Hanging here
        // leaves a zombie that a launcher/watchdog reads as "still running", so one crash
        // becomes a permanent stuck reconnect; exiting lets it be relaunched cleanly.
        if let Err(err) = weylus.start(&conf, |_msg| {}) {
            error!("Failed to start Weylus: {err}. Exiting.");
            std::process::exit(1);
        }
        // --virtual-display (no-gui only): create/remove the Weylus virtual monitor headlessly,
        // mirroring the GUI's Enable/Disable buttons so a virtual second display can be tested
        // without the panel. The driver uses a fixed monitor id, so re-enabling replaces rather
        // than stacks.
        if let Some(vd) = conf.virtual_display.as_deref() {
            use weylus::virtual_display::{self, VirtualDisplayConfig, VirtualDisplayResult};
            let log_result = |res: VirtualDisplayResult| match res {
                VirtualDisplayResult::Success(msg) => info!("{msg}"),
                VirtualDisplayResult::Error(msg) => error!("Virtual display: {msg}"),
                VirtualDisplayResult::UnsupportedPlatform => {
                    warn!("Virtual display is not supported on this platform.")
                }
            };
            if vd.eq_ignore_ascii_case("off") || vd.eq_ignore_ascii_case("disable") {
                log_result(virtual_display::disable());
                std::process::exit(0);
            }
            match VirtualDisplayConfig::parse_mode(vd) {
                Some(cfg) => {
                    log_result(virtual_display::enable(&cfg));
                    // No device is connected yet: arm the cursor barrier so the blank virtual
                    // display can't steal the cursor until a client connects.
                    virtual_display::lock_out_cursor();
                    // Best-effort teardown on Ctrl-C / console close so the virtual monitor
                    // doesn't outlive the Weylus process.
                    #[cfg(target_os = "windows")]
                    install_virtual_display_cleanup();
                }
                None => {
                    error!(
                        "Invalid --virtual-display mode '{vd}'; expected WxH@R \
                         (e.g. 2560x1440@90) or 'off'."
                    );
                    std::process::exit(1);
                }
            }
        }
        #[cfg(unix)]
        {
            let mut signals = Signals::new(TERM_SIGNALS).unwrap();
            for sig in signals.forever() {
                info!(
                    "Shutting down after receiving signal {signame} ({sig})...",
                    signame = signal_name(sig).unwrap_or("UNKNOWN SIGNAL")
                );
                std::thread::spawn(move || {
                    for sig in signals.forever() {
                        warn!(
                            "Received second signal {signame} ({sig}) while shutting down \
                            gracefully, proceeding with forceful shutdown...",
                            signame = signal_name(sig).unwrap_or("UNKNOWN SIGNAL")
                        );
                        std::process::exit(1);
                    }
                });
                weylus.stop();
                // Match the Windows Ctrl-C handler: remove a flag-created virtual display on exit.
                if conf.virtual_display.is_some() {
                    let _ = weylus::virtual_display::disable();
                }
                break;
            }
        }
        #[cfg(not(unix))]
        {
            loop {
                std::thread::sleep(std::time::Duration::from_secs(86400));
            }
        }
    }
}

/// Install a console control handler that removes the `--virtual-display` monitor when the
/// no-gui process is interrupted (Ctrl-C / console close / logoff / shutdown). Without this
/// the virtual monitor would persist in Windows after Weylus exits, since the driver keeps it
/// until explicitly removed. Best-effort: on any failure the process still terminates.
#[cfg(target_os = "windows")]
fn install_virtual_display_cleanup() {
    use winapi::shared::minwindef::{BOOL, DWORD, TRUE};
    use winapi::um::consoleapi::SetConsoleCtrlHandler;

    unsafe extern "system" fn handler(_ctrl_type: DWORD) -> BOOL {
        let _ = weylus::virtual_display::disable();
        std::process::exit(0);
    }

    unsafe {
        SetConsoleCtrlHandler(Some(handler), TRUE);
    }
}
