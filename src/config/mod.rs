//! User settings, stored as TOML.
//!
//! Location (override with the `MUDFORGE_CONFIG_DIR` environment variable):
//!
//! * Windows: `%APPDATA%\MUDforge\settings.toml`
//! * Linux: `$XDG_CONFIG_HOME/mudforge/settings.toml`, else
//!   `~/.config/mudforge/settings.toml`
//!
//! Session logs go to a `logs` folder next to it. Unknown or missing fields
//! fall back to defaults, so older and newer files both load. A file that
//! fails to parse is renamed to `settings.toml.broken` rather than
//! overwritten.

pub mod profiles;

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub use profiles::Profile;

use crate::automation::{Alias, Trigger};
use crate::telnet::Protocols;
use crate::terminal::Encoding;

pub const SETTINGS_FILE: &str = "settings.toml";

/// How the output looks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Appearance {
    pub font_size: f32,
    /// Palette preset name, e.g. "MUDforge" or "xterm".
    pub palette: String,
    pub bold_is_bright: bool,
    pub encoding: Encoding,
    pub show_side_panel: bool,
    pub scrollback_lines: usize,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            font_size: 14.0,
            palette: "MUDforge".into(),
            bold_is_bright: true,
            encoding: Encoding::Auto,
            show_side_panel: true,
            scrollback_lines: crate::terminal::DEFAULT_SCROLLBACK,
        }
    }
}

/// How typed input is handled.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct InputSettings {
    /// Splits one line into several commands; empty disables.
    pub command_separator: String,
    /// Show sent commands in the output.
    pub echo_commands: bool,
    pub history_size: usize,
}

impl Default for InputSettings {
    fn default() -> Self {
        Self {
            command_separator: ";".into(),
            echo_commands: true,
            history_size: 500,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub appearance: Appearance,
    pub input: InputSettings,
    pub protocols: Protocols,
    pub profiles: Vec<Profile>,
    /// Apply to every session.
    pub aliases: Vec<Alias>,
    pub triggers: Vec<Trigger>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            appearance: Appearance::default(),
            input: InputSettings::default(),
            protocols: Protocols::default(),
            profiles: vec![Profile::new("Demo server", "localhost", 4000)],
            aliases: Vec::new(),
            triggers: Vec::new(),
        }
    }
}

/// Result of loading settings.
#[derive(Debug)]
pub struct Loaded {
    pub settings: Settings,
    /// Something to tell the user (e.g. a parse error), if any.
    pub warning: Option<String>,
}

impl Settings {
    /// Loads from `dir`, falling back to defaults.
    pub fn load_from(dir: &Path) -> Loaded {
        let path = dir.join(SETTINGS_FILE);
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Loaded {
                    settings: Settings::default(),
                    warning: None,
                };
            }
            Err(error) => {
                return Loaded {
                    settings: Settings::default(),
                    warning: Some(format!("Could not read {}: {error}", path.display())),
                };
            }
        };
        match toml::from_str(&text) {
            Ok(settings) => Loaded {
                settings,
                warning: None,
            },
            Err(error) => {
                let backup = dir.join(format!("{SETTINGS_FILE}.broken"));
                let moved = std::fs::rename(&path, &backup).is_ok();
                let note = if moved {
                    format!(" It was moved to {}.", backup.display())
                } else {
                    String::new()
                };
                Loaded {
                    settings: Settings::default(),
                    warning: Some(format!(
                        "Settings file {} could not be parsed, using defaults.{note}\n{error}",
                        path.display()
                    )),
                }
            }
        }
    }

    /// Saves to `dir` atomically (write a temporary file, then rename).
    pub fn save_to(&self, dir: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        let text = toml::to_string_pretty(self).map_err(std::io::Error::other)?;
        let temporary = dir.join(format!("{SETTINGS_FILE}.tmp"));
        std::fs::write(&temporary, text)?;
        std::fs::rename(&temporary, dir.join(SETTINGS_FILE))
    }

    pub fn load() -> Loaded {
        match config_dir() {
            Some(dir) => Self::load_from(&dir),
            None => Loaded {
                settings: Settings::default(),
                warning: Some(
                    "No configuration directory found; settings will not be saved.".into(),
                ),
            },
        }
    }

    pub fn save(&self) -> std::io::Result<()> {
        let dir =
            config_dir().ok_or_else(|| std::io::Error::other("no configuration directory"))?;
        self.save_to(&dir)
    }
}

/// The directory holding `settings.toml` and `logs/`.
pub fn config_dir() -> Option<PathBuf> {
    let env = |name: &str| {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    if let Some(dir) = env("MUDFORGE_CONFIG_DIR") {
        return Some(dir);
    }
    if cfg!(windows) {
        env("APPDATA").map(|dir| dir.join("MUDforge"))
    } else {
        env("XDG_CONFIG_HOME")
            .or_else(|| env("HOME").map(|home| home.join(".config")))
            .map(|dir| dir.join("mudforge"))
    }
}

/// Where session logs are written.
pub fn logs_dir() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join("logs"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mudforge-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn round_trips_through_toml() {
        let dir = temp_dir("roundtrip");
        let mut settings = Settings::default();
        settings.appearance.font_size = 18.0;
        settings.appearance.encoding = Encoding::Cp437;
        settings.protocols.mxp = false;
        let mut profile = Profile::new("Aardwolf", "aardmud.org", 23);
        profile.aliases.push(Alias {
            pattern: "k".into(),
            expansion: "kill $*".into(),
            ..Alias::default()
        });
        profile.triggers.push(Trigger {
            pattern: "You are hungry".into(),
            send: "eat bread".into(),
            ..Trigger::default()
        });
        settings.profiles.push(profile);
        settings.save_to(&dir).unwrap();
        let loaded = Settings::load_from(&dir);
        assert!(loaded.warning.is_none());
        assert_eq!(loaded.settings, settings);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn missing_file_gives_defaults() {
        let dir = temp_dir("missing");
        let loaded = Settings::load_from(&dir);
        assert!(loaded.warning.is_none());
        assert_eq!(loaded.settings, Settings::default());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn partial_file_fills_in_defaults() {
        let dir = temp_dir("partial");
        std::fs::write(
            dir.join(SETTINGS_FILE),
            "[appearance]\nfont_size = 20.0\n\n[[profiles]]\nname = \"X\"\nhost = \"x.org\"\n",
        )
        .unwrap();
        let loaded = Settings::load_from(&dir);
        assert!(loaded.warning.is_none(), "{:?}", loaded.warning);
        assert_eq!(loaded.settings.appearance.font_size, 20.0);
        assert_eq!(loaded.settings.appearance.palette, "MUDforge");
        assert_eq!(loaded.settings.profiles.len(), 1);
        assert_eq!(loaded.settings.profiles[0].port, 23);
        assert_eq!(loaded.settings.input, InputSettings::default());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn broken_file_is_moved_aside_not_overwritten() {
        let dir = temp_dir("broken");
        std::fs::write(dir.join(SETTINGS_FILE), "this is = = not toml").unwrap();
        let loaded = Settings::load_from(&dir);
        assert!(loaded.warning.is_some());
        assert_eq!(loaded.settings, Settings::default());
        assert!(dir.join("settings.toml.broken").exists());
        assert!(!dir.join(SETTINGS_FILE).exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
