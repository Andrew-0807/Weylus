use std::net::IpAddr;
use std::{fs, path::PathBuf};

use clap::Parser;
use serde::{Deserialize, Serialize};
use tracing::{debug, warn};

#[derive(Serialize, Deserialize, Parser, Debug, Clone)]
#[command(version, about, long_about = None)]
pub struct Config {
    #[arg(long, help = "Access code")]
    pub access_code: Option<String>,
    #[arg(long, default_value = "0.0.0.0", help = "Bind address")]
    pub bind_address: IpAddr,
    #[arg(long, default_value = "1701", help = "Web port")]
    pub web_port: u16,
    #[cfg(target_os = "linux")]
    #[arg(
        long,
        default_value_t = true,
        help = "Try to use hardware acceleration through the Video Acceleration API."
    )]
    #[serde(default = "default_true")]
    pub try_vaapi: bool,
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    #[arg(
        long,
        default_value_t = true,
        help = "Try to use Nvidia's NVENC to encode the video via GPU."
    )]
    #[serde(default = "default_true")]
    pub try_nvenc: bool,
    #[cfg(target_os = "macos")]
    #[arg(
        long,
        default_value_t = true,
        help = "Try to use hardware acceleration through the VideoToolbox API."
    )]
    #[serde(default = "default_true")]
    pub try_videotoolbox: bool,
    #[cfg(target_os = "windows")]
    #[arg(
        long,
        default_value_t = true,
        help = "Try to use hardware acceleration through the MediaFoundation API."
    )]
    #[serde(default = "default_true")]
    pub try_mediafoundation: bool,
    #[arg(long, help = "Start Weylus server immediately on program start.")]
    #[serde(default)]
    pub auto_start: bool,
    /// Desktop agent (Tauri) only: start hidden to the tray instead of showing
    /// the control panel on launch. Not a CLI arg — set from the panel toggle,
    /// persisted in weylus.toml. The standalone binary ignores it.
    #[arg(skip)]
    #[serde(default)]
    pub start_minimized: bool,
    #[arg(long, help = "Run Weylus without gui and start immediately.")]
    #[serde(default)]
    pub no_gui: bool,
    /// Calibration knob (BUILD-SPEC D5): tune the encoder for the fat, reliable USB
    /// link (steady high-bitrate, low-latency) instead of lossy Wi-Fi, and pin
    /// client-side adaptive quality OFF. Default off keeps Wi-Fi-friendly behavior.
    #[arg(
        long,
        help = "Tune for the USB link: steady high quality, adaptive quality off."
    )]
    #[serde(default)]
    pub usb_link: bool,
    #[cfg(target_os = "linux")]
    #[arg(long, help = "Wayland/PipeWire Support.")]
    #[serde(default)]
    pub wayland_support: bool,

    #[arg(long, help = "Print template of index.html served by Weylus.")]
    #[serde(skip)]
    pub print_index_html: bool,
    #[arg(long, help = "Print access.html served by Weylus.")]
    #[serde(skip)]
    pub print_access_html: bool,
    #[arg(long, help = "Print style.css served by Weylus.")]
    #[serde(skip)]
    pub print_style_css: bool,
    #[arg(long, help = "Print lib.js served by Weylus.")]
    #[serde(skip)]
    pub print_lib_js: bool,

    #[arg(
        long,
        help = "Use custom template of index.html to be served by Weylus."
    )]
    #[serde(skip)]
    pub custom_index_html: Option<PathBuf>,
    #[arg(long, help = "Use custom access.html to be served by Weylus.")]
    #[serde(skip)]
    pub custom_access_html: Option<PathBuf>,
    #[arg(long, help = "Use custom style.css to be served by Weylus.")]
    #[serde(skip)]
    pub custom_style_css: Option<PathBuf>,
    #[arg(long, help = "Use custom lib.js to be served by Weylus.")]
    #[serde(skip)]
    pub custom_lib_js: Option<PathBuf>,

    #[arg(long, help = "Print shell completions for given shell.")]
    #[serde(skip)]
    pub completions: Option<clap_complete::Shell>,

    /// Show the "Connect via USB" panel section (Android over adb).
    /// Shown by default now that it is functional; pass `--show-usb-section false`
    /// to hide it (e.g. if adb is not installed and the section is just clutter).
    #[arg(
        long,
        action = clap::ArgAction::Set,
        default_value_t = true,
        help = "Show the USB (adb) connection section in the GUI."
    )]
    #[serde(default = "default_true")]
    pub show_usb_section: bool,

    /// Show the virtual-display toggle section (experimental virtual monitor support).
    #[arg(
        long,
        action = clap::ArgAction::Set,
        default_value_t = true,
        help = "Show the virtual display section in the GUI."
    )]
    #[serde(default = "default_true")]
    pub show_virtual_display_section: bool,

    /// In `--no-gui` mode, create the Weylus virtual display on startup and remove it on
    /// shutdown (Ctrl-C). The GUI already has Enable/Disable buttons for this; the flag
    /// gives the headless path the same control so a virtual second monitor can be tested
    /// without the panel. Optional mode `WxH@R` (e.g. `2560x1440@90`); with no value it uses
    /// 1920x1080@165. Pass `off` to remove an existing virtual display and exit. Requires the
    /// virtual-display-rs driver — see driver/README.md. Ignored unless `--no-gui` is set.
    #[arg(
        long,
        num_args = 0..=1,
        default_missing_value = "1920x1080@165",
        value_name = "WxH@R",
        help = "no-gui: create a virtual display on start (mode WxH@R, default 1920x1080@165; 'off' removes it)."
    )]
    #[serde(default)]
    pub virtual_display: Option<String>,
}

fn default_true() -> bool {
    true
}

pub fn read_config() -> Option<Config> {
    if let Some(mut config_path) = dirs::config_dir() {
        config_path.push("weylus");
        config_path.push("weylus.toml");
        match fs::read_to_string(&config_path) {
            Ok(s) => match toml::from_str(&s) {
                Ok(c) => Some(c),
                Err(e) => {
                    warn!("Failed to read configuration file: {}", e);
                    None
                }
            },
            Err(err) => {
                match err.kind() {
                    std::io::ErrorKind::NotFound => {
                        debug!("Failed to read configuration file: {}", err)
                    }
                    _ => warn!("Failed to read configuration file: {}", err),
                }
                None
            }
        }
    } else {
        None
    }
}

pub fn write_config(conf: &Config) {
    match dirs::config_dir() {
        Some(mut config_path) => {
            config_path.push("weylus");
            if !config_path.exists() {
                if let Err(err) = fs::create_dir_all(&config_path) {
                    warn!("Failed create directory for configuration: {}", err);
                    return;
                }
            }
            config_path.push("weylus.toml");
            if let Err(err) = fs::write(
                config_path,
                &toml::to_string_pretty(&conf).expect("Failed to encode config to toml."),
            ) {
                warn!("Failed to write configuration file: {}", err);
            }
        }
        None => {
            warn!("Failed to find configuration directory!");
        }
    }
}

/// A `Config` with all-default values (as if invoked with no CLI args). Handy
/// for library consumers (the Tauri desktop app) that don't parse argv.
pub fn default_config() -> Config {
    Config::parse_from(["weylus"])
}

pub fn get_config() -> Config {
    let args = std::env::args();
    if let Some(mut config) = read_config() {
        if args.len() > 1 {
            config.update_from(args);
        }
        config
    } else {
        Config::parse()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    // The USB calibration knob (BUILD-SPEC D5): off by default (Wi-Fi tuning),
    // flipped on by `--usb-link`. This is the branch the encoder tuning keys off.
    #[test]
    fn usb_link_flag() {
        assert!(!Config::parse_from(["weylus"]).usb_link);
        assert!(Config::parse_from(["weylus", "--usb-link"]).usb_link);
    }
}
