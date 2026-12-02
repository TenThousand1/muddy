//! User settings, stored as TOML.
//!
//! Location (override with the `MUDDY_CONFIG_DIR` environment variable):
//!
//! * Windows: `%APPDATA%\Muddy\settings.toml`
//! * Linux: `$XDG_CONFIG_HOME/muddy/settings.toml`, else
//!   `~/.config/muddy/settings.toml`
//!
//! Session logs go to a `logs` folder next to it. Unknown or missing fields
//! fall back to defaults, so older and newer files both load. A file that
//! fails to parse is renamed to `settings.toml.broken` rather than
//! overwritten.

pub mod profiles;

use std::collections::{BTreeMap, BTreeSet};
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
    /// Palette preset name, e.g. "Muddy" or "xterm".
    pub palette: String,
    pub bold_is_bright: bool,
    pub encoding: Encoding,
    pub show_side_panel: bool,
    /// Which edge of the window the status/capture panel sits on.
    pub side_panel_position: PanelSide,
    /// Which end of that edge the contents hug: on the left/right sides,
    /// Start is the top corner; on the top/bottom, Start is the left corner.
    pub side_panel_align: PanelAlign,
    /// Show the GMCP/MSDP/MSSP browser under the status bars.
    pub show_status_details: bool,
    /// The command line uses the output's font size instead of the UI's.
    pub input_matches_font: bool,
    /// The command line spans only the output column, not under the panel.
    pub input_under_output: bool,
    pub scrollback_lines: usize,
    /// Status bars the user hid, by label (e.g. `QUINTESSENCE`).
    pub hidden_gauges: BTreeSet<String>,
    /// Status bar colors chosen by the user, keyed by the bar's label
    /// (e.g. `HP`, `MANA`) as `[r, g, b]`. Bars not listed use defaults.
    /// Kept last: TOML tables must follow plain values.
    pub gauge_colors: BTreeMap<String, [u8; 3]>,
    /// Capture panels that have had their own window, by panel name. Kept
    /// after docking back so a window reopens where it was.
    pub capture_windows: BTreeMap<String, PopoutWindow>,
}

impl Appearance {
    /// Whether this capture panel is currently in its own window.
    pub fn is_popped_out(&self, panel: &str) -> bool {
        self.capture_windows.get(panel).is_some_and(|w| w.open)
    }

    /// Opens or docks a capture panel's window, keeping its saved place.
    pub fn set_popped_out(&mut self, panel: &str, open: bool) {
        if open {
            self.capture_windows
                .entry(panel.to_string())
                .or_default()
                .open = true;
        } else if let Some(window) = self.capture_windows.get_mut(panel) {
            window.open = false;
        }
    }
}

/// A capture panel's own window: whether it is open, and where it sits so
/// it reopens there (e.g. on a second monitor).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PopoutWindow {
    pub open: bool,
    /// Top-left corner on the desktop, in points; `None` lets the OS pick.
    pub position: Option<[f32; 2]>,
    /// Inside size, in points.
    pub size: [f32; 2],
    pub always_on_top: bool,
}

impl Default for PopoutWindow {
    fn default() -> Self {
        Self {
            open: false,
            position: None,
            size: [480.0, 360.0],
            always_on_top: false,
        }
    }
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            font_size: 14.0,
            palette: "Muddy".into(),
            bold_is_bright: true,
            encoding: Encoding::Auto,
            show_side_panel: true,
            side_panel_position: PanelSide::Right,
            side_panel_align: PanelAlign::Start,
            show_status_details: true,
            input_matches_font: true,
            input_under_output: false,
            scrollback_lines: crate::terminal::DEFAULT_SCROLLBACK,
            hidden_gauges: BTreeSet::new(),
            gauge_colors: BTreeMap::new(),
            capture_windows: BTreeMap::new(),
        }
    }
}

/// Window edge for the status/capture panel.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PanelSide {
    Left,
    #[default]
    Right,
    Top,
    Bottom,
}

impl PanelSide {
    pub const ALL: [PanelSide; 4] = [Self::Left, Self::Right, Self::Top, Self::Bottom];

    pub fn label(self) -> &'static str {
        match self {
            Self::Left => "Left",
            Self::Right => "Right",
            Self::Top => "Top",
            Self::Bottom => "Bottom",
        }
    }

    /// Top and bottom panels lay their bars out side by side.
    pub fn is_horizontal(self) -> bool {
        matches!(self, Self::Top | Self::Bottom)
    }

    /// Every edge and corner, in menu order.
    pub const CORNERS: [(PanelSide, PanelAlign); 8] = [
        (Self::Left, PanelAlign::Start),
        (Self::Left, PanelAlign::End),
        (Self::Right, PanelAlign::Start),
        (Self::Right, PanelAlign::End),
        (Self::Top, PanelAlign::Start),
        (Self::Top, PanelAlign::End),
        (Self::Bottom, PanelAlign::Start),
        (Self::Bottom, PanelAlign::End),
    ];

    /// "Left side, top corner", "Bottom edge, right corner", ...
    pub fn corner_label(self, align: PanelAlign) -> String {
        let corner = match (self.is_horizontal(), align) {
            (false, PanelAlign::Start) => "top",
            (false, PanelAlign::End) => "bottom",
            (true, PanelAlign::Start) => "left",
            (true, PanelAlign::End) => "right",
        };
        let edge = if self.is_horizontal() { "edge" } else { "side" };
        format!("{} {edge}, {corner} corner", self.label())
    }
}

/// Which end of its edge the panel's contents sit at.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PanelAlign {
    /// Top (left/right sides) or left (top/bottom edges).
    #[default]
    Start,
    /// Bottom (left/right sides) or right (top/bottom edges).
    End,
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
    if let Some(dir) = env("MUDDY_CONFIG_DIR") {
        return Some(dir);
    }
    if cfg!(windows) {
        env("APPDATA").map(|dir| dir.join("Muddy"))
    } else {
        env("XDG_CONFIG_HOME")
            .or_else(|| env("HOME").map(|home| home.join(".config")))
            .map(|dir| dir.join("muddy"))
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
        let dir = std::env::temp_dir().join(format!("muddy-test-{name}-{}", std::process::id()));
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
        settings.appearance.side_panel_position = PanelSide::Bottom;
        settings.appearance.input_matches_font = false;
        settings.appearance.input_under_output = true;
        settings.appearance.side_panel_align = PanelAlign::End;
        settings.appearance.show_status_details = false;
        settings
            .appearance
            .hidden_gauges
            .insert("QUINTESSENCE".into());
        settings.appearance.capture_windows.insert(
            "Chat".into(),
            PopoutWindow {
                open: true,
                position: Some([2100.0, 40.0]),
                size: [500.0, 700.0],
                always_on_top: true,
            },
        );
        settings
            .appearance
            .capture_windows
            .insert("Tells".into(), PopoutWindow::default());
        settings
            .appearance
            .gauge_colors
            .insert("BLOODPOOL".into(), [150, 20, 30]);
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
        assert_eq!(loaded.settings.appearance.palette, "Muddy");
        assert_eq!(loaded.settings.profiles.len(), 1);
        assert_eq!(loaded.settings.profiles[0].port, 23);
        assert_eq!(loaded.settings.input, InputSettings::default());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn docking_a_window_keeps_its_place() {
        let mut look = Appearance::default();
        assert!(!look.is_popped_out("Chat"));
        look.set_popped_out("Chat", true);
        assert!(look.is_popped_out("Chat"));
        look.capture_windows.get_mut("Chat").unwrap().position = Some([2100.0, 40.0]);
        look.set_popped_out("Chat", false);
        assert!(!look.is_popped_out("Chat"));
        // Popping out again reopens where it was (e.g. the second monitor).
        look.set_popped_out("Chat", true);
        assert_eq!(look.capture_windows["Chat"].position, Some([2100.0, 40.0]));
        // Docking something never popped out does nothing.
        look.set_popped_out("Tells", false);
        assert!(!look.capture_windows.contains_key("Tells"));
    }

    #[test]
    fn corner_labels() {
        assert_eq!(
            PanelSide::Left.corner_label(PanelAlign::End),
            "Left side, bottom corner"
        );
        assert_eq!(
            PanelSide::Top.corner_label(PanelAlign::End),
            "Top edge, right corner"
        );
        // All eight placements are distinct.
        let labels: std::collections::BTreeSet<String> = PanelSide::CORNERS
            .iter()
            .map(|(side, align)| side.corner_label(*align))
            .collect();
        assert_eq!(labels.len(), 8);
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
