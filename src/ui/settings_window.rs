//! The Settings window: profiles, aliases, triggers, input and display.
//! Edits `Settings` in place; the app saves and applies changes.

use std::time::{Duration, Instant};

use eframe::egui;

use muddy::automation::{Alias, AliasSet, Trigger, TriggerSet};
use muddy::config::{Character, PanelSide, Profile, Settings};
use muddy::terminal::{Encoding, Palette};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Profiles,
    Aliases,
    Triggers,
    General,
}

/// Which list of aliases/triggers is being edited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scope {
    Global,
    Profile(usize),
}

pub struct SettingsWindow {
    pub open: bool,
    tab: Tab,
    scope: Scope,
    selected_profile: usize,
    /// When the Save button last saved, and whether it worked.
    last_save: Option<(Instant, bool)>,
    /// Whether a character has a saved password, by vault account, looked
    /// up once rather than every frame.
    saved_passwords: std::collections::HashMap<String, bool>,
    /// The character (index in the shown profile) whose password is being
    /// typed, and what has been typed.
    password_entry: Option<(usize, String)>,
    /// What happened to the last password change.
    password_note: Option<String>,
}

/// How long "Saved" shows after clicking Save.
const SAVED_NOTE: Duration = Duration::from_secs(2);

impl Default for SettingsWindow {
    fn default() -> Self {
        Self {
            open: false,
            tab: Tab::Profiles,
            scope: Scope::Global,
            selected_profile: 0,
            last_save: None,
            saved_passwords: std::collections::HashMap::new(),
            password_entry: None,
            password_note: None,
        }
    }
}

impl SettingsWindow {
    /// Opens the window on a profile (e.g. "edit this session's profile").
    pub fn open_profile(&mut self, settings: &Settings, name: Option<&str>) {
        self.open = true;
        if let Some(index) = name.and_then(|n| settings.profiles.iter().position(|p| p.name == n)) {
            self.selected_profile = index;
        }
    }

    /// The app reports how a Save-button save went.
    pub fn saved(&mut self, ok: bool) {
        self.last_save = Some((Instant::now(), ok));
    }

    /// Returns true when the Save button was clicked this frame.
    /// `profile` is the active tab's profile, whose status bars are shown.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        settings: &mut Settings,
        profile: Option<&str>,
    ) -> bool {
        let mut open = self.open;
        let mut save = false;
        egui::Window::new("Settings")
            .open(&mut open)
            .default_size([720.0, 480.0])
            .resizable(true)
            .collapsible(false)
            .show(ctx, |ui| {
                // Pinned to the bottom so it stays put on every tab.
                egui::TopBottomPanel::bottom("settings_save_row")
                    .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(0, 6)))
                    .show_inside(ui, |ui| {
                        ui.horizontal(|ui| {
                            save = ui
                                .button("Save")
                                .on_hover_text("Save now (changes also save on their own)")
                                .clicked();
                            match self.last_save {
                                Some((at, ok)) if at.elapsed() < SAVED_NOTE => {
                                    if ok {
                                        ui.label("Saved");
                                    } else {
                                        ui.colored_label(
                                            ui.visuals().warn_fg_color,
                                            "Could not save (see the notice above)",
                                        );
                                    }
                                    ui.ctx().request_repaint_after(SAVED_NOTE);
                                }
                                _ => {}
                            }
                        });
                    });
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.tab, Tab::Profiles, "Profiles");
                    ui.selectable_value(&mut self.tab, Tab::Aliases, "Aliases");
                    ui.selectable_value(&mut self.tab, Tab::Triggers, "Triggers");
                    ui.selectable_value(&mut self.tab, Tab::General, "Input & display");
                });
                ui.separator();
                match self.tab {
                    Tab::Profiles => self.profiles(ui, settings),
                    Tab::Aliases => self.aliases(ui, settings),
                    Tab::Triggers => self.triggers(ui, settings),
                    Tab::General => general(ui, settings, profile),
                }
            });
        self.open = open;
        save
    }

    fn profiles(&mut self, ui: &mut egui::Ui, settings: &mut Settings) {
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_width(180.0);
                egui::ScrollArea::vertical()
                    .id_salt("profile_list")
                    .max_height(330.0)
                    .show(ui, |ui| {
                        for (index, profile) in settings.profiles.iter().enumerate() {
                            ui.selectable_value(&mut self.selected_profile, index, &profile.name);
                        }
                    });
                ui.horizontal(|ui| {
                    if ui.button("Add").clicked() {
                        settings.profiles.push(Profile::new(
                            &unique_name(settings, "New profile"),
                            "",
                            23,
                        ));
                        self.selected_profile = settings.profiles.len() - 1;
                    }
                    if ui.button("Duplicate").clicked()
                        && let Some(profile) = settings.profiles.get(self.selected_profile).cloned()
                    {
                        let mut copy = profile;
                        copy.name = unique_name(settings, &format!("{} copy", copy.name));
                        settings.profiles.push(copy);
                        self.selected_profile = settings.profiles.len() - 1;
                    }
                    if ui.button("Delete").clicked()
                        && self.selected_profile < settings.profiles.len()
                    {
                        settings.profiles.remove(self.selected_profile);
                        self.selected_profile = self.selected_profile.saturating_sub(1);
                        self.scope = Scope::Global;
                    }
                });
            });
            ui.separator();
            let Some(profile) = settings.profiles.get_mut(self.selected_profile) else {
                ui.label("No profiles. Click Add to create one.");
                return;
            };
            ui.vertical(|ui| {
                egui::Grid::new("profile_fields")
                    .num_columns(2)
                    .spacing([12.0, 8.0])
                    .show(ui, |ui| {
                        ui.label("Name");
                        ui.text_edit_singleline(&mut profile.name);
                        ui.end_row();
                        ui.label("Host");
                        ui.text_edit_singleline(&mut profile.host);
                        ui.end_row();
                        ui.label("Port");
                        ui.add(egui::DragValue::new(&mut profile.port).range(1..=65535));
                        ui.end_row();
                        ui.label("Encoding");
                        egui::ComboBox::from_id_salt("profile_encoding")
                            .selected_text(profile.encoding.map_or("Default", |e| e.label()))
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut profile.encoding, None, "Default");
                                for encoding in Encoding::ALL {
                                    ui.selectable_value(
                                        &mut profile.encoding,
                                        Some(encoding),
                                        encoding.label(),
                                    );
                                }
                            });
                        ui.end_row();
                        ui.label("Logging");
                        ui.checkbox(
                            &mut profile.log_sessions,
                            "Write a log file for every session",
                        );
                        ui.end_row();
                        ui.label("Encryption");
                        ui.vertical(|ui| {
                            ui.checkbox(
                                &mut profile.tls,
                                "Use TLS (encrypted; needs the game's TLS port)",
                            );
                            ui.add_enabled(
                                profile.tls,
                                egui::Checkbox::new(
                                    &mut profile.tls_accept_any_certificate,
                                    "Accept any certificate (self-signed servers; not verified)",
                                ),
                            );
                        });
                        ui.end_row();
                    });
                ui.add_space(8.0);
                self.characters(ui, profile);
                ui.add_space(8.0);
                ui.weak(format!(
                    "{} and {} belong to this profile (edit them in the Aliases/Triggers tabs).",
                    count(profile.aliases.len(), "alias", "aliases"),
                    count(profile.triggers.len(), "trigger", "triggers"),
                ));
            });
        });
    }

    /// The profile's characters and their saved passwords.
    fn characters(&mut self, ui: &mut egui::Ui, profile: &mut Profile) {
        use muddy::config::credentials;

        ui.strong("Characters");
        ui.weak(
            "Pick one next to the profile when connecting: Muddy sends the name, \
             the password when asked, then Enter.",
        );
        let (host, port) = (profile.host.trim().to_string(), profile.port);
        let mut remove = None;
        for (index, character) in profile.characters.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut character.name)
                        .hint_text("name")
                        .desired_width(120.0),
                );
                let name = character.name.trim().to_string();
                let usable = !name.is_empty() && !host.is_empty();
                let account = credentials::account(&host, port, &name);
                let saved = usable
                    && *self
                        .saved_passwords
                        .entry(account.clone())
                        .or_insert_with(|| {
                            matches!(credentials::password(&host, port, &name), Ok(Some(_)))
                        });
                match &mut self.password_entry {
                    Some((editing, typed)) if *editing == index => {
                        let field = ui.add(
                            egui::TextEdit::singleline(typed)
                                .password(true)
                                .hint_text("password")
                                .desired_width(120.0),
                        );
                        let enter =
                            field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        if (ui.button("Save").clicked() || enter) && !typed.is_empty() {
                            let result = credentials::save_password(&host, port, &name, typed);
                            typed.clear();
                            self.password_note = Some(match result {
                                Ok(()) => format!("Saved {name}'s password in the system vault."),
                                Err(error) => format!("Not saved: {error}"),
                            });
                            self.saved_passwords.remove(&account);
                            self.password_entry = None;
                        } else if ui.button("Cancel").clicked() {
                            self.password_entry = None;
                        }
                    }
                    _ => {
                        ui.weak(if saved {
                            "password saved"
                        } else {
                            "no password"
                        });
                        if ui
                            .add_enabled(
                                usable,
                                egui::Button::new(if saved {
                                    "Change password"
                                } else {
                                    "Set password"
                                }),
                            )
                            .on_disabled_hover_text("Needs a name, and a host on this profile")
                            .clicked()
                        {
                            self.password_entry = Some((index, String::new()));
                            self.password_note = None;
                        }
                        if saved && ui.button("Forget").clicked() {
                            let result = credentials::forget_password(&host, port, &name);
                            self.password_note = Some(match result {
                                Ok(()) => format!("Forgot {name}'s password."),
                                Err(error) => format!("Could not forget it: {error}"),
                            });
                            self.saved_passwords.remove(&account);
                        }
                    }
                }
                if ui
                    .button("Remove")
                    .on_hover_text("Remove this character and forget its saved password")
                    .clicked()
                {
                    remove = Some((index, name, account));
                }
            });
        }
        if let Some((index, name, account)) = remove {
            if !name.is_empty() && !host.is_empty() {
                let _ = credentials::forget_password(&host, port, &name);
            }
            self.saved_passwords.remove(&account);
            profile.characters.remove(index);
            self.password_entry = None;
        }
        if ui.button("Add character").clicked() {
            profile.characters.push(Character::default());
        }
        if let Some(note) = &self.password_note {
            ui.weak(note);
        }
        ui.weak(
            "Passwords are kept in Windows Credential Manager (or your system keyring \
             on Linux), never in settings.toml.",
        );
    }

    /// The scope picker shared by the Aliases and Triggers tabs.
    fn scope_picker(&mut self, ui: &mut egui::Ui, settings: &Settings) {
        if let Scope::Profile(index) = self.scope
            && index >= settings.profiles.len()
        {
            self.scope = Scope::Global;
        }
        ui.horizontal(|ui| {
            ui.label("Applies to");
            let label = match self.scope {
                Scope::Global => "All sessions".to_string(),
                Scope::Profile(index) => format!("Profile: {}", settings.profiles[index].name),
            };
            egui::ComboBox::from_id_salt("automation_scope")
                .selected_text(label)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.scope, Scope::Global, "All sessions");
                    for (index, profile) in settings.profiles.iter().enumerate() {
                        ui.selectable_value(
                            &mut self.scope,
                            Scope::Profile(index),
                            format!("Profile: {}", profile.name),
                        );
                    }
                });
        });
    }

    fn aliases(&mut self, ui: &mut egui::Ui, settings: &mut Settings) {
        self.scope_picker(ui, settings);
        ui.weak("Word alias: first word matches; $1..$9 are the next words, $* all of them (appended if unused). Regex alias: $0 is the match, $1.. the groups. Use ; for several commands.");
        ui.separator();
        let list = match self.scope {
            Scope::Global => &mut settings.aliases,
            Scope::Profile(index) => &mut settings.profiles[index].aliases,
        };
        let mut remove = None;
        egui::ScrollArea::vertical()
            .id_salt("alias_list")
            .max_height(300.0)
            .show(ui, |ui| {
                egui::Grid::new("alias_grid")
                    .num_columns(5)
                    .striped(true)
                    .show(ui, |ui| {
                        ui.strong("On");
                        ui.strong("Pattern");
                        ui.strong("Regex");
                        ui.strong("Expands to");
                        ui.label("");
                        ui.end_row();
                        for (index, alias) in list.iter_mut().enumerate() {
                            ui.checkbox(&mut alias.enabled, "");
                            ui.add(
                                egui::TextEdit::singleline(&mut alias.pattern).desired_width(140.0),
                            );
                            ui.checkbox(&mut alias.regex, "");
                            ui.add(
                                egui::TextEdit::singleline(&mut alias.expansion)
                                    .desired_width(320.0),
                            );
                            if ui.small_button("Delete").clicked() {
                                remove = Some(index);
                            }
                            ui.end_row();
                        }
                    });
            });
        if let Some(index) = remove {
            list.remove(index);
        }
        if ui.button("Add alias").clicked() {
            list.push(Alias::default());
        }
        show_errors(ui, &AliasSet::new([list.as_slice()]).errors);
    }

    fn triggers(&mut self, ui: &mut egui::Ui, settings: &mut Settings) {
        self.scope_picker(ui, settings);
        ui.weak("Triggers run on each completed line and prompt. Send may use $0..$9 (regex groups) and ;. Colors: #RRGGBB or a name like red.");
        ui.separator();
        let list = match self.scope {
            Scope::Global => &mut settings.triggers,
            Scope::Profile(index) => &mut settings.profiles[index].triggers,
        };
        let mut remove = None;
        egui::ScrollArea::vertical()
            .id_salt("trigger_list")
            .max_height(320.0)
            .show(ui, |ui| {
                for (index, trigger) in list.iter_mut().enumerate() {
                    let title = if trigger.pattern.is_empty() {
                        "(new trigger)".to_string()
                    } else {
                        trigger.pattern.clone()
                    };
                    egui::CollapsingHeader::new(title)
                        .id_salt(("trigger", index))
                        .default_open(trigger.pattern.is_empty())
                        .show(ui, |ui| {
                            egui::Grid::new(("trigger_fields", index))
                                .num_columns(2)
                                .show(ui, |ui| {
                                    ui.label("Pattern");
                                    ui.horizontal(|ui| {
                                        ui.add(
                                            egui::TextEdit::singleline(&mut trigger.pattern)
                                                .desired_width(300.0),
                                        );
                                        ui.checkbox(&mut trigger.regex, "Regex");
                                        ui.checkbox(&mut trigger.ignore_case, "Ignore case");
                                        ui.checkbox(&mut trigger.enabled, "Enabled");
                                    });
                                    ui.end_row();
                                    ui.label("Send");
                                    ui.add(
                                        egui::TextEdit::singleline(&mut trigger.send)
                                            .desired_width(300.0),
                                    );
                                    ui.end_row();
                                    ui.label("Highlight");
                                    ui.horizontal(|ui| {
                                        ui.label("text");
                                        ui.add(
                                            egui::TextEdit::singleline(&mut trigger.highlight_fg)
                                                .desired_width(80.0),
                                        );
                                        ui.label("background");
                                        ui.add(
                                            egui::TextEdit::singleline(&mut trigger.highlight_bg)
                                                .desired_width(80.0),
                                        );
                                    });
                                    ui.end_row();
                                    ui.label("Other");
                                    ui.horizontal(|ui| {
                                        ui.checkbox(&mut trigger.gag, "Gag (hide line)");
                                        ui.label("Copy to panel");
                                        ui.add(
                                            egui::TextEdit::singleline(&mut trigger.capture)
                                                .desired_width(100.0)
                                                .hint_text("e.g. Chat"),
                                        );
                                        ui.label("Tag");
                                        ui.add(
                                            egui::TextEdit::singleline(&mut trigger.capture_tag)
                                                .desired_width(60.0)
                                                .hint_text("e.g. OOC"),
                                        )
                                        .on_hover_text(
                                            "Shown as [OOC] in front of each captured line",
                                        );
                                    });
                                    ui.end_row();
                                });
                            if ui.small_button("Delete trigger").clicked() {
                                remove = Some(index);
                            }
                        });
                }
            });
        if let Some(index) = remove {
            list.remove(index);
        }
        if ui.button("Add trigger").clicked() {
            list.push(Trigger::default());
        }
        show_errors(ui, &TriggerSet::new([list.as_slice()]).errors);
    }
}

fn general(ui: &mut egui::Ui, settings: &mut Settings, profile: Option<&str>) {
    egui::Grid::new("general_settings")
        .num_columns(2)
        .spacing([12.0, 8.0])
        .show(ui, |ui| {
            let input = &mut settings.input;
            ui.label("Command separator");
            ui.add(egui::TextEdit::singleline(&mut input.command_separator).desired_width(40.0))
                .on_hover_text("Splits one line into several commands. Empty to disable. Type \\; for a literal separator.");
            ui.end_row();
            ui.label("Echo sent commands");
            ui.checkbox(&mut input.echo_commands, "");
            ui.end_row();
            ui.label("History size");
            ui.add(egui::DragValue::new(&mut input.history_size).range(10..=10_000));
            ui.end_row();
            ui.label("Speedwalk prefix");
            ui.add(egui::TextEdit::singleline(&mut input.speedwalk_prefix).desired_width(40.0))
                .on_hover_text(
                    "Type this then a speedwalk to walk it: .2s6e3n sends south twice, east six \
                     times, north three times; (open south) is sent as typed. Empty to disable.",
                );
            ui.end_row();
            let sync = &mut settings.sync;
            ui.label("Map sync folder")
                .on_hover_text("For maps shared between your computers");
            ui.add(
                egui::TextEdit::singleline(&mut sync.maps_folder)
                    .hint_text("e.g. C:\\Users\\you\\Documents\\muddy-maps")
                    .desired_width(320.0),
            )
            .on_hover_text(
                "A clone of a private git repository (e.g. on GitHub) on this computer. \
                 Maps are pulled when you connect and pushed when you disconnect, quit or \
                 click Sync on the Map tab. Each computer writes only its own file, so syncs \
                 never conflict. Maps are still saved locally too. Empty turns sync off.",
            );
            ui.end_row();
            ui.label("This computer's name");
            ui.add(
                egui::TextEdit::singleline(&mut sync.machine)
                    .hint_text(muddy::mapper::sync::machine_name(""))
                    .desired_width(160.0),
            )
            .on_hover_text("Used in this computer's map file names. Empty uses the computer name.");
            ui.end_row();

            let look = &mut settings.appearance;
            let layout = muddy::config::layout_in(
                &mut settings.profiles,
                &mut settings.quick_connect_layout,
                profile,
            );
            ui.label("Font size");
            ui.add(egui::Slider::new(&mut look.font_size, 8.0..=32.0).step_by(1.0));
            ui.end_row();
            ui.label("Command line");
            ui.checkbox(&mut look.input_matches_font, "Match the output font size");
            ui.end_row();
            ui.label("");
            ui.checkbox(
                &mut look.input_under_output,
                "Line up with the output (not under the side panel)",
            );
            ui.end_row();
            ui.label("Colors");
            egui::ComboBox::from_id_salt("palette")
                .selected_text(look.palette.clone())
                .show_ui(ui, |ui| {
                    for (name, _) in Palette::PRESETS {
                        ui.selectable_value(&mut look.palette, name.to_string(), name);
                    }
                });
            ui.end_row();
            ui.label("Bold as bright");
            ui.checkbox(&mut look.bold_is_bright, "");
            ui.end_row();
            ui.label("Default encoding");
            egui::ComboBox::from_id_salt("default_encoding")
                .selected_text(look.encoding.label())
                .show_ui(ui, |ui| {
                    for encoding in Encoding::ALL {
                        ui.selectable_value(&mut look.encoding, encoding, encoding.label());
                    }
                });
            ui.end_row();
            ui.label("Scrollback lines");
            ui.add(egui::DragValue::new(&mut look.scrollback_lines).range(500..=200_000));
            ui.end_row();
            ui.label("Side panel");
            ui.checkbox(&mut look.show_side_panel, "Show status and capture panels");
            ui.end_row();
            ui.label("Panel position");
            egui::ComboBox::from_id_salt("side_panel_position")
                .selected_text(
                    look.side_panel_position
                        .corner_label(look.side_panel_align),
                )
                .show_ui(ui, |ui| {
                    for (side, align) in PanelSide::CORNERS {
                        let current =
                            look.side_panel_position == side && look.side_panel_align == align;
                        if ui
                            .selectable_label(current, side.corner_label(align))
                            .clicked()
                        {
                            look.side_panel_position = side;
                            look.side_panel_align = align;
                        }
                    }
                });
            ui.end_row();
            ui.label("Status details");
            ui.checkbox(
                &mut look.show_status_details,
                "Show the GMCP/MSDP/MSSP tree under the bars",
            );
            ui.end_row();
            ui.label("Hidden status bars")
                .on_hover_text("For the profile of the tab you are on");
            ui.horizontal_wrapped(|ui| {
                if layout.hidden_gauges.is_empty() {
                    ui.weak("None. Click a bar to hide it.");
                }
                let mut shown = None;
                for label in &layout.hidden_gauges {
                    if ui
                        .button(format!("Show {label}"))
                        .clicked()
                    {
                        shown = Some(label.clone());
                    }
                }
                if let Some(label) = shown {
                    layout.hidden_gauges.remove(&label);
                }
            });
            ui.end_row();
            ui.label("Status bar colors")
                .on_hover_text("For the profile of the tab you are on");
            ui.horizontal(|ui| {
                ui.weak("Click a bar to change it.");
                if ui
                    .add_enabled(
                        !layout.gauge_colors.is_empty(),
                        egui::Button::new("Reset all"),
                    )
                    .clicked()
                {
                    layout.gauge_colors.clear();
                }
            });
            ui.end_row();

            let p = &mut settings.protocols;
            ui.label("Protocols");
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut p.mccp, "MCCP");
                ui.checkbox(&mut p.gmcp, "GMCP");
                ui.checkbox(&mut p.msdp, "MSDP");
                ui.checkbox(&mut p.mssp, "MSSP");
                ui.checkbox(&mut p.mxp, "MXP");
                ui.checkbox(&mut p.charset, "CHARSET");
            });
            ui.end_row();

            ui.label("Windows").on_hover_text("For every profile, not just this tab's");
            ui.horizontal(|ui| {
                let saved = settings.saved_window_count();
                if ui
                    .add_enabled(saved > 0, egui::Button::new("Reset all windows"))
                    .on_hover_text(
                        "Docks every pop-out window back into the side panel and forgets \
                         where they were, and puts side panel sections back to their \
                         automatic heights, in every profile. Use it if a pop-out crashes \
                         Muddy or opens off-screen.",
                    )
                    .clicked()
                {
                    settings.reset_windows();
                }
                if saved == 0 {
                    ui.weak("Nothing saved.");
                }
            });
            ui.end_row();
        });
    ui.add_space(8.0);
    match muddy::config::config_dir() {
        Some(dir) => ui.weak(format!("Saved automatically to {}", dir.display())),
        None => ui.weak("No configuration directory: settings are not saved."),
    };
}

fn show_errors(ui: &mut egui::Ui, errors: &[String]) {
    for error in errors {
        ui.colored_label(ui.visuals().error_fg_color, error);
    }
}

fn unique_name(settings: &Settings, base: &str) -> String {
    let taken = |name: &str| settings.profiles.iter().any(|p| p.name == name);
    if !taken(base) {
        return base.to_string();
    }
    (2..)
        .map(|n| format!("{base} {n}"))
        .find(|name| !taken(name))
        .expect("some name is free")
}

fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}
