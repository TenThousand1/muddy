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

pub mod credentials;
pub mod profiles;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub use profiles::{Character, Profile};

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
    /// Read only, from settings written before the game layout moved into
    /// profiles (v0.5.10 and earlier); see [`Settings::migrate_layout`].
    #[serde(rename = "hidden_gauges", skip_serializing)]
    pub old_hidden_gauges: Option<BTreeSet<String>>,
    #[serde(rename = "side_tabs", skip_serializing)]
    pub old_side_tabs: Option<BTreeSet<String>>,
    #[serde(rename = "gauge_colors", skip_serializing)]
    pub old_gauge_colors: Option<BTreeMap<String, [u8; 3]>>,
    #[serde(rename = "capture_windows", skip_serializing)]
    pub old_capture_windows: Option<BTreeMap<String, PopoutWindow>>,
}

/// How one game's screen is set up: which side-panel tabs show, which
/// panels have their own window, and the status bars. Kept per profile, so
/// another MUD starts clean (its bars and channels are different anyway).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GameLayout {
    /// Side-panel tabs switched on (`Status`, `Map`, `Chat`, ...); several
    /// can show at once, stacked.
    pub side_tabs: BTreeSet<String>,
    /// Status bars the user hid, by label (e.g. `QUINTESSENCE`).
    pub hidden_gauges: BTreeSet<String>,
    /// Status bar colors chosen by the user, keyed by the bar's label
    /// (e.g. `HP`, `MANA`) as `[r, g, b]`. Bars not listed use defaults.
    pub gauge_colors: BTreeMap<String, [u8; 3]>,
    /// Panels (capture panels, the map) that have had their own window, by
    /// name. Kept after docking back so a window reopens where it was.
    pub capture_windows: BTreeMap<String, PopoutWindow>,
    /// Share of the side panel's height each stacked section (`Status`,
    /// `Map`, `Chat`, ...) was dragged to, from 0 to 1. Sections never
    /// dragged are left out and get their automatic height.
    pub side_section_shares: BTreeMap<String, f32>,
    /// The same for sections side by side on a top/bottom side panel:
    /// share of its width, kept apart because widths and heights differ.
    pub side_section_width_shares: BTreeMap<String, f32>,
}

impl Default for GameLayout {
    fn default() -> Self {
        Self {
            side_tabs: BTreeSet::from(["Status".to_string()]),
            hidden_gauges: BTreeSet::new(),
            gauge_colors: BTreeMap::new(),
            capture_windows: BTreeMap::new(),
            side_section_shares: BTreeMap::new(),
            side_section_width_shares: BTreeMap::new(),
        }
    }
}

impl GameLayout {
    /// Whether this panel is currently in its own window.
    pub fn is_popped_out(&self, panel: &str) -> bool {
        self.capture_windows.get(panel).is_some_and(|w| w.open)
    }

    /// Opens or docks a panel's window, keeping its saved place.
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

/// The layout for a session using `profile` (by name), or `fallback` for a
/// session without one (or whose profile was deleted). Takes the fields
/// separately so callers can borrow other settings at the same time.
pub fn layout_in<'a>(
    profiles: &'a mut [Profile],
    fallback: &'a mut GameLayout,
    profile: Option<&str>,
) -> &'a mut GameLayout {
    match profile.and_then(|name| profiles.iter_mut().find(|p| p.name == name)) {
        Some(profile) => &mut profile.layout,
        None => fallback,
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

/// The smallest a pop-out window may be, in points.
pub const POPOUT_MIN_SIZE: [f32; 2] = [200.0, 120.0];
/// The largest saved size a pop-out window is reopened at, in points.
const POPOUT_MAX_SIZE: f32 = 8192.0;
/// Saved corners further than this from the desktop origin are not real
/// places (Windows parks minimized windows near -32000).
const POPOUT_MAX_OFFSET: f32 = 20000.0;

impl PopoutWindow {
    /// The saved place and size, made safe to open a window with. A hand-
    /// edited or corrupt settings file can hold NaN, zero or absurd values,
    /// and a window opened at those can fail to draw. A bad corner becomes
    /// `None` (the OS picks); a bad size is clamped or reset.
    pub fn safe_place(&self) -> (Option<[f32; 2]>, [f32; 2]) {
        let position = self.position.filter(|p| {
            p.iter()
                .all(|v| v.is_finite() && v.abs() < POPOUT_MAX_OFFSET)
        });
        let default = PopoutWindow::default().size;
        let size = [0, 1].map(|i| {
            let v = self.size[i];
            if v.is_finite() {
                v.clamp(POPOUT_MIN_SIZE[i], POPOUT_MAX_SIZE)
            } else {
                default[i]
            }
        });
        (position, size)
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
            old_hidden_gauges: None,
            old_side_tabs: None,
            old_gauge_colors: None,
            old_capture_windows: None,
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

/// Map sync between machines (see `mapper::sync`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SyncSettings {
    /// A local clone of a git repository (e.g. a private GitHub repo) to
    /// share maps through; empty turns sync off. Maps are still saved
    /// locally too.
    pub maps_folder: String,
    /// This machine's name in the map file names; empty uses the computer
    /// name.
    pub machine: String,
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
    /// A command starting with this is a speedwalk (`.2s6e3n`); empty
    /// disables.
    pub speedwalk_prefix: String,
}

impl Default for InputSettings {
    fn default() -> Self {
        Self {
            command_separator: ";".into(),
            echo_commands: true,
            history_size: 500,
            speedwalk_prefix: ".".into(),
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
    /// Layout for sessions without a profile (quick connect). Each profile
    /// has its own.
    pub quick_connect_layout: GameLayout,
    /// Sharing maps between machines through a git repository.
    pub sync: SyncSettings,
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
            quick_connect_layout: GameLayout::default(),
            sync: SyncSettings::default(),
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
        match toml::from_str::<Settings>(&text) {
            Ok(mut settings) => {
                settings.migrate_layout();
                Loaded {
                    settings,
                    warning: None,
                }
            }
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

    /// The game layout for a session using `profile`.
    pub fn layout(&self, profile: Option<&str>) -> &GameLayout {
        match profile.and_then(|name| self.profiles.iter().find(|p| p.name == name)) {
            Some(profile) => &profile.layout,
            None => &self.quick_connect_layout,
        }
    }

    pub fn layout_mut(&mut self, profile: Option<&str>) -> &mut GameLayout {
        layout_in(&mut self.profiles, &mut self.quick_connect_layout, profile)
    }

    /// How many window places are saved across every profile and quick
    /// connect: pop-out windows plus side panel section sizes.
    pub fn saved_window_count(&self) -> usize {
        self.profiles
            .iter()
            .map(|p| &p.layout)
            .chain(std::iter::once(&self.quick_connect_layout))
            .map(|l| {
                l.capture_windows.len()
                    + l.side_section_shares.len()
                    + l.side_section_width_shares.len()
            })
            .sum()
    }

    /// Docks every pop-out window and forgets where all of them were, and
    /// puts side panel sections back to their automatic sizes, in every
    /// profile and quick connect. The way out when a saved window crashes
    /// Muddy or opens off-screen; reachable from Settings before connecting.
    /// Side tabs, hidden bars and bar colors are preferences and stay.
    pub fn reset_windows(&mut self) {
        for layout in self
            .profiles
            .iter_mut()
            .map(|p| &mut p.layout)
            .chain(std::iter::once(&mut self.quick_connect_layout))
        {
            layout.capture_windows.clear();
            layout.side_section_shares.clear();
            layout.side_section_width_shares.clear();
        }
    }

    /// Docks every open pop-out window in every profile and forgets where
    /// those were, so a window that crashed or hung Muddy is not reopened
    /// on the next start. Windows already docked keep their places.
    /// Returns how many were docked.
    pub fn dock_open_windows(&mut self) -> usize {
        let mut docked = 0;
        for layout in self
            .profiles
            .iter_mut()
            .map(|p| &mut p.layout)
            .chain(std::iter::once(&mut self.quick_connect_layout))
        {
            for window in layout.capture_windows.values_mut().filter(|w| w.open) {
                *window = PopoutWindow::default();
                docked += 1;
            }
        }
        docked
    }

    /// Settings from before the game layout was per profile kept it in
    /// `[appearance]`, shared by every MUD. That layout was set up for the
    /// MUDs the user already had profiles for, so it goes to each profile
    /// with a server that has no layout of its own yet; quick connect and
    /// new profiles start clean. The old fields are dropped on next save.
    pub fn migrate_layout(&mut self) {
        let look = &mut self.appearance;
        if look.old_side_tabs.is_none()
            && look.old_hidden_gauges.is_none()
            && look.old_gauge_colors.is_none()
            && look.old_capture_windows.is_none()
        {
            return;
        }
        let defaults = GameLayout::default();
        let old = GameLayout {
            side_tabs: look.old_side_tabs.take().unwrap_or(defaults.side_tabs),
            hidden_gauges: look.old_hidden_gauges.take().unwrap_or_default(),
            gauge_colors: look.old_gauge_colors.take().unwrap_or_default(),
            capture_windows: look.old_capture_windows.take().unwrap_or_default(),
            side_section_shares: BTreeMap::new(),
            side_section_width_shares: BTreeMap::new(),
        };
        for profile in &mut self.profiles {
            if !profile.host.trim().is_empty() && profile.layout == GameLayout::default() {
                profile.layout = old.clone();
            }
        }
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

/// The directory holding `settings.toml`, `logs/` and `maps/`.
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

/// Where the mapper keeps one map file per server.
pub fn maps_dir() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join("maps"))
}

/// Written while Muddy runs and removed on a clean exit. Still there at
/// startup means the last run crashed, hung and was killed, or lost power.
const RUNNING_MARKER: &str = "running";

/// Marks Muddy as running in `dir`. Returns true when the previous run did
/// not exit cleanly (its marker is still there).
pub fn mark_running_in(dir: &Path) -> bool {
    let marker = dir.join(RUNNING_MARKER);
    let unclean = marker.exists();
    let _ = std::fs::create_dir_all(dir);
    let _ = std::fs::write(&marker, std::process::id().to_string());
    unclean
}

/// Clears the running marker on a clean exit.
pub fn clear_running_in(dir: &Path) {
    let _ = std::fs::remove_file(dir.join(RUNNING_MARKER));
}

/// [`mark_running_in`] for the real configuration directory.
pub fn mark_running() -> bool {
    config_dir().is_some_and(|dir| mark_running_in(&dir))
}

/// [`clear_running_in`] for the real configuration directory.
pub fn clear_running() {
    if let Some(dir) = config_dir() {
        clear_running_in(&dir);
    }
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
            .quick_connect_layout
            .hidden_gauges
            .insert("QUINTESSENCE".into());
        let mut profile = Profile::new("Aardwolf", "aardmud.org", 23);
        let layout = &mut profile.layout;
        layout.side_tabs.insert("Chat".into());
        layout.capture_windows.insert(
            "Chat".into(),
            PopoutWindow {
                open: true,
                position: Some([2100.0, 40.0]),
                size: [500.0, 700.0],
                always_on_top: true,
            },
        );
        layout
            .capture_windows
            .insert("Tells".into(), PopoutWindow::default());
        layout
            .gauge_colors
            .insert("BLOODPOOL".into(), [150, 20, 30]);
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
    fn old_shared_layout_moves_into_profiles() {
        let dir = temp_dir("migrate");
        // Written by v0.5.10: the layout lived in [appearance].
        std::fs::write(
            dir.join(SETTINGS_FILE),
            r#"
[appearance]
font_size = 22.0
side_tabs = ["Chat", "Map", "Status"]
hidden_gauges = ["WILLPOWER"]

[appearance.gauge_colors]
BLOODPOOL = [140, 20, 50]

[appearance.capture_windows.Chat]
open = true
size = [800.0, 1000.0]

[[profiles]]
name = "Midgaard"
host = "mud.example.com"
port = 2000

[[profiles]]
name = "New profile"
host = ""
"#,
        )
        .unwrap();
        let loaded = Settings::load_from(&dir);
        assert!(loaded.warning.is_none(), "{:?}", loaded.warning);
        let mut settings = loaded.settings;
        let game = settings.layout(Some("Midgaard")).clone();
        assert_eq!(game.side_tabs.len(), 3);
        assert!(game.hidden_gauges.contains("WILLPOWER"));
        assert_eq!(game.gauge_colors["BLOODPOOL"], [140, 20, 50]);
        assert!(game.is_popped_out("Chat"));
        // A profile without a server, quick connect and unknown profiles
        // start clean.
        assert_eq!(*settings.layout(Some("New profile")), GameLayout::default());
        assert_eq!(*settings.layout(None), GameLayout::default());
        assert_eq!(*settings.layout(Some("Gone")), GameLayout::default());
        assert_eq!(settings.appearance.font_size, 22.0);

        // Saved again: the old fields are gone and it reloads the same.
        settings.save_to(&dir).unwrap();
        let text = std::fs::read_to_string(dir.join(SETTINGS_FILE)).unwrap();
        assert!(!text.contains("[appearance.capture_windows"));
        let again = Settings::load_from(&dir).settings;
        assert_eq!(again, settings);

        // Editing one profile's layout leaves the others alone.
        settings
            .layout_mut(Some("New profile"))
            .side_tabs
            .insert("Map".into());
        assert_eq!(settings.layout(Some("Midgaard")).side_tabs, game.side_tabs);
        assert_eq!(*settings.layout(None), GameLayout::default());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn docking_a_window_keeps_its_place() {
        let mut look = GameLayout::default();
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
    fn reset_windows_docks_every_profile_and_keeps_preferences() {
        let mut settings = Settings::default();
        for name in ["Midgaard", "Other"] {
            settings.profiles.push(Profile {
                name: name.into(),
                ..Profile::default()
            });
        }
        let game = settings.layout_mut(Some("Midgaard"));
        game.set_popped_out("Chat", true);
        game.set_popped_out("Map", true);
        game.side_section_shares.insert("Map".into(), 0.6);
        game.side_section_width_shares.insert("Chat".into(), 0.4);
        game.gauge_colors.insert("HP".into(), [200, 0, 0]);
        game.hidden_gauges.insert("WILLPOWER".into());
        settings
            .layout_mut(Some("Other"))
            .set_popped_out("Tells", true);
        settings.layout_mut(None).set_popped_out("Chat", true);
        let tabs = settings.layout(Some("Midgaard")).side_tabs.clone();
        assert_eq!(settings.saved_window_count(), 6);

        settings.reset_windows();

        assert_eq!(settings.saved_window_count(), 0);
        for profile in [Some("Midgaard"), Some("Other"), None] {
            let layout = settings.layout(profile);
            assert!(layout.capture_windows.is_empty());
            assert!(layout.side_section_shares.is_empty());
            assert!(layout.side_section_width_shares.is_empty());
        }
        // Preferences are not window places: they stay.
        let game = settings.layout(Some("Midgaard"));
        assert_eq!(game.gauge_colors["HP"], [200, 0, 0]);
        assert!(game.hidden_gauges.contains("WILLPOWER"));
        assert_eq!(game.side_tabs, tabs);
    }

    #[test]
    fn running_marker_spots_an_unclean_exit() {
        let dir = temp_dir("running");
        // First start: nothing before it.
        assert!(!mark_running_in(&dir));
        clear_running_in(&dir);
        // Clean exit, then start again: still clean.
        assert!(!mark_running_in(&dir));
        // No clear (a crash, or killed while hung): the next start sees it.
        assert!(mark_running_in(&dir));
        clear_running_in(&dir);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn docking_open_windows_after_a_crash() {
        let mut settings = Settings::default();
        settings.profiles.push(Profile {
            name: "Midgaard".into(),
            ..Profile::default()
        });
        let game = settings.layout_mut(Some("Midgaard"));
        game.set_popped_out("Chat", true);
        game.capture_windows.get_mut("Chat").unwrap().position = Some([4481.0, 778.0]);
        game.set_popped_out("Tells", true);
        game.set_popped_out("Tells", false);
        game.capture_windows.get_mut("Tells").unwrap().position = Some([10.0, 10.0]);
        settings.layout_mut(None).set_popped_out("Map", true);

        assert_eq!(settings.dock_open_windows(), 2);
        let game = settings.layout(Some("Midgaard"));
        // The open one is docked and its suspect place forgotten.
        assert_eq!(game.capture_windows["Chat"], PopoutWindow::default());
        // One already docked kept its place.
        assert_eq!(game.capture_windows["Tells"].position, Some([10.0, 10.0]));
        assert!(!settings.layout(None).is_popped_out("Map"));
        // Nothing left to dock.
        assert_eq!(settings.dock_open_windows(), 0);
    }

    #[test]
    fn safe_place_fixes_bad_saved_values() {
        let good = PopoutWindow {
            open: true,
            position: Some([-1900.0, 40.0]),
            size: [613.0, 560.0],
            always_on_top: false,
        };
        // A real place on a monitor left of the main one is kept.
        assert_eq!(good.safe_place(), (Some([-1900.0, 40.0]), [613.0, 560.0]));

        let bad = PopoutWindow {
            position: Some([-32000.0, -32000.0]),
            size: [0.0, f32::NAN],
            ..good.clone()
        };
        assert_eq!(bad.safe_place(), (None, [POPOUT_MIN_SIZE[0], 360.0]));

        let huge = PopoutWindow {
            position: Some([f32::INFINITY, 0.0]),
            size: [1.0e9, 50.0],
            ..good
        };
        assert_eq!(
            huge.safe_place(),
            (None, [POPOUT_MAX_SIZE, POPOUT_MIN_SIZE[1]])
        );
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
