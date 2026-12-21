//! Composable per-device Profile (BUILD-SPEC layer-5 / decision D6).
//!
//! A [`Profile`] is persisted PC-side, keyed by adb device serial, and is
//! **composable** rather than a fixed role. It has three orthogonal axes:
//! [`Source`] (what to show), [`Input`] (what to inject) and [`VideoConfig`]
//! (the stream mode). "Drawing" and "Second Display" are *presets* over these
//! axes (see the associated constructors), never enum variants of the model.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tracing::warn;

/// What the device shows — the "source" axis.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Source {
    /// Mirror an existing (primary) monitor.
    Primary,
    /// Extend the desktop onto a virtual monitor.
    Virtual,
    /// The virtual monitor is the box's *only* output (headless mini-PC).
    VirtualSole,
}

/// What the device injects — the "input" axis.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Input {
    /// Inject nothing — a passive display surface.
    None,
    /// Touch / mouse pointer.
    Pointer,
    /// Pressure + tilt stylus.
    Stylus,
}

/// The video stream mode — the "video" axis.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct VideoConfig {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

impl VideoConfig {
    /// Whether the mode is inside the range the virtual display and encoder accept.
    pub fn is_valid(&self) -> bool {
        (640..=4096).contains(&self.width)
            && (480..=2160).contains(&self.height)
            && (1..=244).contains(&self.fps)
    }
}

/// Settings a connected tablet changed from its in-app panel.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ClientSettings {
    pub serial: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub input: Input,
    pub source: Source,
    #[serde(default)]
    pub monitor: Option<String>,
}

impl Default for VideoConfig {
    /// The BUILD-SPEC quality bar (D5): 2560x1440 @ 90 fps.
    fn default() -> Self {
        Self {
            width: 2560,
            height: 1440,
            fps: 90,
        }
    }
}

/// A composable, per-device profile: source x input x video.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Profile {
    pub source: Source,
    pub input: Input,
    pub video: VideoConfig,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monitor: Option<String>,
    /// Open the shell (installing it if missing) when this device plugs in. Off for a device set
    /// up in the panel until you turn it on. A profile saved without the field predates the
    /// setting and keeps the auto-connect it always had.
    #[serde(default = "auto_connect_legacy")]
    pub auto_connect: bool,
}

fn auto_connect_legacy() -> bool {
    true
}

impl Profile {
    /// Preset: `{ source: primary, input: stylus }` — the owner's drawing use.
    pub fn drawing() -> Self {
        Self {
            source: Source::Primary,
            input: Input::Stylus,
            video: VideoConfig::default(),
            monitor: None,
            auto_connect: false,
        }
    }

    /// Preset: `{ source: virtual, input: none }` — a passive second display.
    pub fn second_display() -> Self {
        Self {
            source: Source::Virtual,
            input: Input::None,
            video: VideoConfig::default(),
            monitor: None,
            auto_connect: false,
        }
    }

    /// Preset: `{ source: virtual, input: pointer }` — custom preset (interactive
    /// second display / custom configuration).
    pub fn custom() -> Self {
        Self {
            source: Source::Virtual,
            input: Input::Pointer,
            video: VideoConfig::default(),
            monitor: None,
            auto_connect: false,
        }
    }

    /// Preset: `{ source: virtual-sole, input: pointer }` — headless mini-PC
    /// second display with touch (retained for backward compatibility).
    pub fn mini_pc() -> Self {
        Self {
            source: Source::VirtualSole,
            input: Input::Pointer,
            video: VideoConfig::default(),
            monitor: None,
            auto_connect: false,
        }
    }

    /// The role passed to the web client via `?role=...` so it can branch
    /// (a passive display hides all input/drawing chrome).
    ///
    /// Currently derived purely from the input axis: `none` -> `"display"`
    /// (passive video surface), otherwise `"drawing"`. This mapping may be
    /// refined as the client grows more roles.
    pub fn role_url_param(&self) -> &'static str {
        match self.input {
            Input::None => "display",
            _ => "drawing",
        }
    }

    /// This profile with a tablet's settings applied, or `None` when the mode is out of range.
    /// A headless profile stays headless when the tablet selects the virtual display.
    pub fn with_client_settings(&self, s: &ClientSettings) -> Option<Self> {
        let video = VideoConfig {
            width: s.width,
            height: s.height,
            fps: s.fps,
        };
        if !video.is_valid() {
            return None;
        }
        let source = match (self.source, s.source) {
            (Source::VirtualSole, Source::Virtual) => Source::VirtualSole,
            (_, source) => source,
        };
        Some(Self {
            source,
            input: s.input,
            video,
            monitor: (source == Source::Primary)
                .then(|| s.monitor.clone())
                .flatten(),
            auto_connect: self.auto_connect,
        })
    }
}

impl Default for Profile {
    /// The safe default per the BUILD-SPEC first-contact flow: `drawing()`
    /// (streams the existing primary, no virtual-display side effect/flash).
    fn default() -> Self {
        Self::drawing()
    }
}

/// Persists one [`Profile`] per adb serial as a JSON file under the app config
/// directory (`<config>/weylus/profiles/<serial>.json`).
///
/// Reuses the same config-dir mechanism as [`crate::config`] (`dirs::config_dir`
/// + the `weylus` subdir).
pub struct ProfileStore;

impl ProfileStore {
    /// The `profiles/` directory under the app config dir, if resolvable.
    fn profiles_dir() -> Option<PathBuf> {
        let mut dir = dirs::config_dir()?;
        dir.push("weylus");
        dir.push("profiles");
        Some(dir)
    }

    /// Path to a single device's profile file. adb serials for network devices
    /// contain `:` (e.g. `192.168.0.5:5555`), which is invalid on Windows
    /// filesystems, so the serial is sanitized to a filesystem-safe token.
    fn profile_path(dir: &Path, serial: &str) -> PathBuf {
        dir.join(format!("{}.json", sanitize_serial(serial)))
    }

    /// Load the profile for `serial`, falling back to [`Profile::default`] if
    /// none is saved. Never errors out the caller: IO/parse failures are logged
    /// and the default is returned.
    pub fn load(serial: &str) -> Profile {
        match Self::profiles_dir() {
            Some(dir) => Self::load_from(&dir, serial),
            None => {
                warn!("Failed to resolve config directory for profiles.");
                Profile::default()
            }
        }
    }

    fn load_from(dir: &Path, serial: &str) -> Profile {
        match fs::read_to_string(Self::profile_path(dir, serial)) {
            Ok(s) => match serde_json::from_str(&s) {
                Ok(profile) => profile,
                Err(e) => {
                    warn!("Failed to parse profile for {}: {}", serial, e);
                    Profile::default()
                }
            },
            Err(e) => {
                if e.kind() != io::ErrorKind::NotFound {
                    warn!("Failed to read profile for {}: {}", serial, e);
                }
                Profile::default()
            }
        }
    }

    /// Persist `profile` for `serial`, creating the profiles dir on first save.
    pub fn save(serial: &str, profile: &Profile) -> io::Result<()> {
        let dir = Self::profiles_dir().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "could not resolve config directory for profiles",
            )
        })?;
        Self::save_to(&dir, serial, profile)
    }

    fn save_to(dir: &Path, serial: &str, profile: &Profile) -> io::Result<()> {
        fs::create_dir_all(dir)?;
        let json = serde_json::to_string_pretty(profile)?;
        fs::write(Self::profile_path(dir, serial), json)
    }

    /// Whether a profile is already saved for `serial`. Used by the
    /// first-contact flow to distinguish a known device from an unknown one.
    pub fn exists(serial: &str) -> bool {
        Self::profiles_dir().is_some_and(|dir| Self::profile_path(&dir, serial).exists())
    }
}

/// Make an adb serial safe as a filename: keep `[A-Za-z0-9._-]`, replace
/// anything else (notably `:` in `host:port` network serials) with `_`.
fn sanitize_serial(serial: &str) -> String {
    serial
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_settings_patch_a_profile_within_limits() {
        let settings = ClientSettings {
            serial: "tablet".into(),
            width: 2040,
            height: 1440,
            fps: 120,
            input: Input::Pointer,
            source: Source::Virtual,
            monitor: Some("DISPLAY1".into()),
        };
        let patched = Profile::mini_pc().with_client_settings(&settings).unwrap();
        assert_eq!(patched.source, Source::VirtualSole);
        assert_eq!(patched.input, Input::Pointer);
        assert_eq!((patched.video.width, patched.video.fps), (2040, 120));
        assert_eq!(patched.monitor, None);

        let primary = ClientSettings {
            source: Source::Primary,
            ..settings.clone()
        };
        let patched = Profile::second_display()
            .with_client_settings(&primary)
            .unwrap();
        assert_eq!(patched.monitor.as_deref(), Some("DISPLAY1"));

        for bad in [
            ClientSettings {
                width: 20,
                ..settings.clone()
            },
            ClientSettings {
                height: 4000,
                ..settings.clone()
            },
            ClientSettings {
                fps: 0,
                ..settings.clone()
            },
        ] {
            assert!(Profile::drawing().with_client_settings(&bad).is_none());
        }
    }

    #[test]
    fn source_serializes_kebab_case() {
        assert_eq!(
            serde_json::to_string(&Source::Primary).unwrap(),
            "\"primary\""
        );
        assert_eq!(
            serde_json::to_string(&Source::Virtual).unwrap(),
            "\"virtual\""
        );
        assert_eq!(
            serde_json::to_string(&Source::VirtualSole).unwrap(),
            "\"virtual-sole\""
        );
    }

    #[test]
    fn input_serializes_kebab_case() {
        assert_eq!(serde_json::to_string(&Input::None).unwrap(), "\"none\"");
        assert_eq!(
            serde_json::to_string(&Input::Pointer).unwrap(),
            "\"pointer\""
        );
        assert_eq!(serde_json::to_string(&Input::Stylus).unwrap(), "\"stylus\"");
    }

    #[test]
    fn profile_round_trips_to_exact_json() {
        let profile = Profile::second_display();
        let json = serde_json::to_string(&profile).unwrap();
        assert_eq!(
            json,
            r#"{"source":"virtual","input":"none","video":{"width":2560,"height":1440,"fps":90},"auto_connect":false}"#
        );
        let back: Profile = serde_json::from_str(&json).unwrap();
        assert_eq!(profile, back);
    }

    #[test]
    fn auto_connect_is_off_for_new_profiles_and_kept_for_old_files() {
        assert!(!Profile::drawing().auto_connect);
        let old = r#"{"source":"virtual","input":"stylus","video":{"width":2000,"height":1414,"fps":120}}"#;
        assert!(serde_json::from_str::<Profile>(old).unwrap().auto_connect);
        let json = serde_json::to_string(&Profile::drawing()).unwrap();
        assert!(!serde_json::from_str::<Profile>(&json).unwrap().auto_connect);
    }

    #[test]
    fn presets_have_correct_values() {
        assert_eq!(
            Profile::drawing(),
            Profile {
                source: Source::Primary,
                input: Input::Stylus,
                video: VideoConfig::default(),
                monitor: None,
                auto_connect: false,
            }
        );
        assert_eq!(
            Profile::second_display(),
            Profile {
                source: Source::Virtual,
                input: Input::None,
                video: VideoConfig::default(),
                monitor: None,
                auto_connect: false,
            }
        );
        assert_eq!(
            Profile::custom(),
            Profile {
                source: Source::Virtual,
                input: Input::Pointer,
                video: VideoConfig::default(),
                monitor: None,
                auto_connect: false,
            }
        );
        assert_eq!(
            Profile::mini_pc(),
            Profile {
                source: Source::VirtualSole,
                input: Input::Pointer,
                video: VideoConfig::default(),
                monitor: None,
                auto_connect: false,
            }
        );
    }

    #[test]
    fn default_is_drawing() {
        assert_eq!(Profile::default(), Profile::drawing());
    }

    #[test]
    fn video_default_is_quality_bar() {
        let v = VideoConfig::default();
        assert_eq!((v.width, v.height, v.fps), (2560, 1440, 90));
    }

    #[test]
    fn role_url_param_maps_input_axis() {
        assert_eq!(Profile::second_display().role_url_param(), "display");
        assert_eq!(Profile::drawing().role_url_param(), "drawing");
        assert_eq!(Profile::mini_pc().role_url_param(), "drawing");
    }

    #[test]
    fn sanitize_replaces_colon() {
        assert_eq!(sanitize_serial("192.168.0.5:5555"), "192.168.0.5_5555");
        assert_eq!(sanitize_serial("ABC123XYZ"), "ABC123XYZ");
    }

    #[test]
    fn store_load_save_round_trip() {
        let dir = std::env::temp_dir().join(format!("weylus_profile_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let serial = "192.168.0.5:5555";
        assert_eq!(ProfileStore::load_from(&dir, serial), Profile::default());

        ProfileStore::save_to(&dir, serial, &Profile::mini_pc()).unwrap();
        assert_eq!(ProfileStore::load_from(&dir, serial), Profile::mini_pc());

        // Older versions saved a `letterbox` field.
        let old = r#"{"source":"virtual","input":"none","video":{"width":2560,"height":1440,"fps":90,"letterbox":true}}"#;
        fs::write(ProfileStore::profile_path(&dir, serial), old).unwrap();
        assert_eq!(
            ProfileStore::load_from(&dir, serial),
            Profile {
                auto_connect: true,
                ..Profile::second_display()
            }
        );

        fs::write(ProfileStore::profile_path(&dir, serial), "{broken").unwrap();
        assert_eq!(ProfileStore::load_from(&dir, serial), Profile::default());

        fs::remove_dir_all(&dir).unwrap();
    }

    /// [`ProfileStore::load`] returns the default for an unknown serial without
    /// erroring (the real store against the real config dir; a random serial is
    /// guaranteed to have no saved file).
    #[test]
    fn load_returns_default_for_unknown_serial() {
        let serial = format!(
            "weylus-nonexistent-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        assert!(!ProfileStore::exists(&serial));
        assert_eq!(ProfileStore::load(&serial), Profile::default());
    }
}
