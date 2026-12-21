use std::fs;
use std::io::Write;
use std::net::IpAddr;
use std::path::{Path, PathBuf};

use clap::parser::ValueSource;
use clap::{ArgMatches, CommandFactory, FromArgMatches, Parser};
use serde::{Deserialize, Serialize};
use tracing::warn;

#[derive(Serialize, Deserialize, Parser, Debug, Clone)]
#[command(version, about, long_about = None)]
pub struct Config {
    #[arg(long, help = "Access code")]
    pub access_code: Option<String>,
    #[arg(long, default_value = "0.0.0.0", help = "Bind address")]
    pub bind_address: IpAddr,
    #[arg(long, default_value = "1701", help = "Web port")]
    pub web_port: u16,
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    #[arg(
        long,
        default_value_t = true,
        help = "Try to use Nvidia's NVENC to encode the video via GPU."
    )]
    #[serde(default = "default_true")]
    pub try_nvenc: bool,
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

/// Weylus' own directory in the user's config dir.
pub fn config_dir() -> Option<PathBuf> {
    Some(dirs::config_dir()?.join("weylus"))
}

/// The saved config, or `None` when there is none yet. An unreadable file is an error: silently
/// using the defaults instead would drop the access code and open the server to the network.
pub fn read_config() -> Result<Option<Config>, String> {
    config_dir().map_or(Ok(None), |dir| read_config_from(&dir))
}

fn read_config_from(dir: &Path) -> Result<Option<Config>, String> {
    let path = dir.join("weylus.toml");
    match fs::read_to_string(&path) {
        Ok(s) => toml::from_str(&s)
            .map(Some)
            .map_err(|err| format!("Failed to read settings from {}: {err}", path.display())),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(format!(
            "Failed to read settings from {}: {err}",
            path.display()
        )),
    }
}

pub fn write_config(conf: &Config) {
    match config_dir() {
        Some(dir) => {
            if let Err(err) = write_config_to(&dir, conf) {
                warn!("Failed to write configuration file: {err}");
            }
        }
        None => warn!("Failed to find configuration directory!"),
    }
}

fn write_config_to(dir: &Path, conf: &Config) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    let path = dir.join("weylus.toml");
    if read_config_from(dir).is_err() {
        // Keep the damaged file, its settings may be recoverable by hand.
        fs::rename(&path, dir.join("weylus.toml.bad"))?;
    }
    // Write beside the file and swap it in, so a crash cannot leave half a config.
    let tmp = dir.join("weylus.toml.tmp");
    let mut file = fs::File::create(&tmp)?;
    file.write_all(
        toml::to_string_pretty(conf)
            .expect("Failed to encode config to toml.")
            .as_bytes(),
    )?;
    file.sync_all()?;
    fs::rename(tmp, path)
}

/// A `Config` with all-default values (as if invoked with no CLI args). Handy
/// for library consumers (the Tauri desktop app) that don't parse argv.
pub fn default_config() -> Config {
    Config::parse_from(["weylus"])
}

pub fn get_config() -> Result<Config, String> {
    let matches = Config::command().get_matches();
    let args = Config::from_arg_matches(&matches).unwrap_or_else(|err| err.exit());
    Ok(match read_config()? {
        Some(saved) => merge(saved, args, &matches),
        None => args,
    })
}

/// `args` with every saved setting the user did not type. clap fills untyped flags with their
/// defaults, which must not override what was saved.
fn merge(saved: Config, mut args: Config, matches: &ArgMatches) -> Config {
    macro_rules! keep_saved {
        ($($(#[$cfg:meta])* $field:ident),* $(,)?) => {$(
            $(#[$cfg])*
            if matches.value_source(stringify!($field)) != Some(ValueSource::CommandLine) {
                args.$field = saved.$field;
            }
        )*};
    }
    keep_saved!(
        access_code,
        bind_address,
        web_port,
        #[cfg(any(target_os = "linux", target_os = "windows"))]
        try_nvenc,
        #[cfg(target_os = "windows")]
        try_mediafoundation,
        auto_start,
        no_gui,
        usb_link,
        #[cfg(target_os = "linux")]
        wayland_support,
        virtual_display,
    );
    args.start_minimized = saved.start_minimized;
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    // The USB calibration knob (BUILD-SPEC D5): off by default (Wi-Fi tuning),
    // flipped on by `--usb-link`. This is the branch the encoder tuning keys off.
    #[test]
    fn usb_link_flag() {
        assert!(!Config::parse_from(["weylus"]).usb_link);
        assert!(Config::parse_from(["weylus", "--usb-link"]).usb_link);
    }

    /// A config whose every saved field differs from its default.
    fn saved() -> Config {
        let mut c = default_config();
        c.access_code = Some("secret".into());
        c.bind_address = "127.0.0.1".parse().unwrap();
        c.web_port = 17993;
        #[cfg(any(target_os = "linux", target_os = "windows"))]
        {
            c.try_nvenc = false;
        }
        #[cfg(target_os = "windows")]
        {
            c.try_mediafoundation = false;
        }
        c.auto_start = true;
        c.start_minimized = true;
        c.no_gui = true;
        c.usb_link = true;
        #[cfg(target_os = "linux")]
        {
            c.wayland_support = true;
        }
        c.virtual_display = Some("1920x1080@60".into());
        c
    }

    fn merged(args: &[&str]) -> Config {
        let matches = Config::command().get_matches_from(args);
        let args = Config::from_arg_matches(&matches).unwrap();
        merge(saved(), args, &matches)
    }

    fn encode(c: &Config) -> String {
        toml::to_string(c).unwrap()
    }

    #[test]
    fn flags_change_only_what_was_typed() {
        let default = toml::Value::try_from(default_config()).unwrap();
        for (key, value) in toml::Value::try_from(saved()).unwrap().as_table().unwrap() {
            assert_ne!(default.get(key), Some(value), "saved() must change {key}");
        }
        // Catches a new setting that `merge` forgets.
        assert_eq!(encode(&merged(&["weylus"])), encode(&saved()));

        let c = merged(&["weylus", "--web-port", "1701"]);
        assert_eq!(c.web_port, 1701, "typing the default value still counts");
        assert_eq!(c.access_code.as_deref(), Some("secret"));
        assert_eq!(c.bind_address, saved().bind_address);
    }

    #[test]
    fn a_damaged_file_is_an_error_and_is_kept() {
        let dir = std::env::temp_dir().join(format!("weylus_config_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        assert!(matches!(read_config_from(&dir), Ok(None)));

        write_config_to(&dir, &saved()).unwrap();
        let read = read_config_from(&dir).unwrap().unwrap();
        assert_eq!(encode(&read), encode(&saved()));
        assert!(!dir.join("weylus.toml.bad").exists());

        let damaged = "access_code = \"secret\"\n";
        fs::write(dir.join("weylus.toml"), damaged).unwrap();
        assert!(read_config_from(&dir).is_err());
        write_config_to(&dir, &saved()).unwrap();
        assert!(read_config_from(&dir).is_ok());
        let kept = fs::read_to_string(dir.join("weylus.toml.bad")).unwrap();
        assert_eq!(kept, damaged);

        fs::remove_dir_all(&dir).unwrap();
    }
}
