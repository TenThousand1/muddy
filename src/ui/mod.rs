mod capture_dialog;
mod popout;
mod session;
mod settings_window;
mod status_panel;
mod terminal_view;

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use capture_dialog::CaptureDialog;
use popout::Popouts;

use eframe::egui;

use muddy::config::{PanelAlign, PanelSide, Profile, Settings};
use muddy::terminal::{Encoding, Palette};
use session::{ConnectionState, Session};
use settings_window::SettingsWindow;
use status_panel::{GaugePrefs, StatusLayout};
use terminal_view::{Highlights, LinkAction, TerminalView};

/// How long after the last change settings are written to disk.
const SAVE_DELAY: Duration = Duration::from_secs(1);
const COMMAND_INPUT: &str = "command_input";
const SEARCH_INPUT: &str = "search_input";

pub struct MuddyApp {
    runtime: tokio::runtime::Handle,
    ctx: egui::Context,
    settings: Settings,
    /// Settings as last applied/saved, to detect edits.
    applied: Settings,
    dirty_since: Option<Instant>,
    sessions: Vec<Session>,
    active: usize,
    view: TerminalView,
    panel_view: TerminalView,
    settings_window: SettingsWindow,
    capture_dialog: CaptureDialog,
    popouts: Popouts,
    /// Output area size in characters, as last measured.
    window_size: (u16, u16),
    /// A message for the user (e.g. a settings problem).
    notice: Option<String>,
}

impl MuddyApp {
    /// `connect_to` (host, port) connects immediately, e.g. from the command line.
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        runtime: tokio::runtime::Handle,
        connect_to: Option<(String, String)>,
    ) -> Self {
        let loaded = Settings::load();
        let mut app = Self {
            runtime,
            ctx: cc.egui_ctx.clone(),
            applied: loaded.settings.clone(),
            settings: loaded.settings,
            dirty_since: None,
            sessions: vec![Session::new("New session")],
            active: 0,
            view: TerminalView::default(),
            panel_view: TerminalView::default(),
            settings_window: SettingsWindow::default(),
            capture_dialog: CaptureDialog::default(),
            popouts: Popouts::default(),
            window_size: (80, 24),
            notice: loaded.warning,
        };
        if let Some(warning) = &app.notice {
            app.sessions[0].terminal.system(&format!("[{warning}]"));
        }
        app.sessions[0].rebuild_automation(&app.settings);
        let first = &mut app.sessions[0];
        // Without an address the tab starts blank (Quick connect); the
        // fields show example text until something is typed or a profile
        // is picked.
        if let Some((host, port)) = connect_to {
            // A saved profile for this address brings its aliases,
            // triggers and logging along.
            let profile = app
                .settings
                .profiles
                .iter()
                .find(|p| p.host.eq_ignore_ascii_case(&host) && p.port.to_string() == port);
            match profile {
                Some(profile) => first.use_profile(profile),
                None => {
                    first.host = host;
                    first.port = port;
                }
            }
            app.connect_active();
        }
        app
    }

    fn session(&mut self) -> &mut Session {
        &mut self.sessions[self.active]
    }

    fn connect_active(&mut self) {
        let session = &mut self.sessions[self.active];
        session.connect(&self.runtime, &self.ctx, &self.settings, self.window_size);
    }

    fn new_tab(&mut self) {
        let mut session = Session::new("New session");
        session.rebuild_automation(&self.settings);
        self.sessions.push(session);
        self.active = self.sessions.len() - 1;
    }

    fn close_tab(&mut self, index: usize) {
        let mut session = self.sessions.remove(index);
        if session.state != ConnectionState::Disconnected {
            session.disconnect();
        }
        session.stop_log();
        if self.sessions.is_empty() {
            self.new_tab();
        }
        if self.active >= self.sessions.len() || self.active > index {
            self.active = self.active.saturating_sub(1).min(self.sessions.len() - 1);
        }
    }

    /// Saves settings a moment after the last edit and applies them to
    /// every session.
    fn sync_settings(&mut self) {
        if self.settings != self.applied {
            let automation_changed = self.settings.aliases != self.applied.aliases
                || self.settings.triggers != self.applied.triggers
                || self.settings.profiles != self.applied.profiles
                || self.settings.appearance.scrollback_lines
                    != self.applied.appearance.scrollback_lines;
            if automation_changed {
                for session in &mut self.sessions {
                    session.rebuild_automation(&self.settings);
                }
            }
            self.applied = self.settings.clone();
            self.dirty_since = Some(Instant::now());
        }
        if let Some(since) = self.dirty_since {
            if since.elapsed() >= SAVE_DELAY {
                self.save_settings();
            } else {
                self.ctx.request_repaint_after(SAVE_DELAY);
            }
        }
        let look = &self.settings.appearance;
        let preset = Palette::PRESETS
            .iter()
            .find(|(name, _)| *name == look.palette)
            .map_or_else(Palette::default, |(_, make)| make());
        let palette = Palette {
            bold_is_bright: look.bold_is_bright,
            ..preset
        };
        self.view.palette = palette.clone();
        self.view.font_size = look.font_size;
        self.panel_view.palette = palette;
        self.panel_view.font_size = (look.font_size - 1.0).max(8.0);
    }

    /// Returns whether the file was written.
    fn save_settings(&mut self) -> bool {
        self.dirty_since = None;
        match self.settings.save() {
            Ok(()) => true,
            Err(error) => {
                self.notice = Some(format!("Could not save settings: {error}"));
                false
            }
        }
    }

    fn link_action(&mut self, action: LinkAction) {
        match action {
            LinkAction::Send(command) => {
                let settings = self.settings.clone();
                self.session().send_expanded(&command, &settings);
            }
            LinkAction::Prompt(command) => {
                let session = self.session();
                session.command = command;
                session.focus_command = true;
            }
            LinkAction::OpenUrl(url) => {
                // Only web links; never file: or other schemes from a server.
                let lower = url.to_ascii_lowercase();
                if lower.starts_with("http://") || lower.starts_with("https://") {
                    self.ctx.open_url(egui::OpenUrl::new_tab(url));
                } else {
                    self.session()
                        .terminal
                        .system(&format!("[Not opening non-web link: {url}]"));
                }
            }
            LinkAction::Copy(text) => self.ctx.copy_text(text),
            LinkAction::CaptureLike(line) => {
                let has_profile = self.sessions[self.active].profile.is_some();
                self.capture_dialog.open(&line, has_profile);
            }
            LinkAction::Find(text) => {
                let search = &mut self.session().search;
                search.query = text;
                search.open = true;
                search.focus = true;
            }
        }
    }

    fn report_window_size(&mut self, size: (u16, u16)) {
        if size != self.window_size {
            self.window_size = size;
            for session in &self.sessions {
                session.set_window_size(size);
            }
        }
    }

    fn menu_bar(&mut self, ui: &mut egui::Ui) {
        ui.menu_button("Session", |ui| {
            if ui.button("New tab").clicked() {
                self.new_tab();
                ui.close();
            }
            let logging = self.session().is_logging();
            if ui
                .button(if logging {
                    "Stop logging"
                } else {
                    "Start logging"
                })
                .clicked()
            {
                let session = self.session();
                if logging {
                    session.stop_log();
                } else {
                    session.start_log();
                }
                ui.close();
            }
            if ui.button("Find in scrollback (Ctrl+F)").clicked() {
                let search = &mut self.session().search;
                search.open = true;
                search.focus = true;
                ui.close();
            }
            if ui.button("Clear scrollback").clicked() {
                self.session().terminal.clear();
                ui.close();
            }
            ui.separator();
            if ui.button("Close tab").clicked() {
                self.close_tab(self.active);
                ui.close();
            }
        });
        ui.menu_button("View", |ui| {
            let look = &mut self.settings.appearance;
            ui.add(
                egui::Slider::new(&mut look.font_size, 8.0..=32.0)
                    .step_by(1.0)
                    .text("Font size"),
            );
            ui.checkbox(
                &mut look.input_matches_font,
                "Command line matches font size",
            );
            ui.checkbox(&mut look.show_side_panel, "Side panel (status, captures)");
            ui.add_enabled_ui(look.show_side_panel, |ui| {
                ui.menu_button("Panel position", |ui| {
                    for (side, align) in PanelSide::CORNERS {
                        let current =
                            look.side_panel_position == side && look.side_panel_align == align;
                        if ui.radio(current, side.corner_label(align)).clicked() {
                            look.side_panel_position = side;
                            look.side_panel_align = align;
                        }
                    }
                });
                ui.checkbox(
                    &mut look.show_status_details,
                    "Status details (GMCP/MSDP/MSSP tree)",
                );
                ui.add_enabled_ui(!look.hidden_gauges.is_empty(), |ui| {
                    ui.menu_button("Hidden status bars", |ui| {
                        let mut shown = None;
                        for label in &look.hidden_gauges {
                            if ui.button(format!("Show {label}")).clicked() {
                                shown = Some(label.clone());
                            }
                        }
                        if let Some(label) = shown {
                            look.hidden_gauges.remove(&label);
                        }
                        ui.separator();
                        if ui.button("Show all").clicked() {
                            look.hidden_gauges.clear();
                        }
                    });
                });
            });
            // Capture panels this session has, plus any already popped out.
            let mut names: BTreeSet<String> =
                self.sessions[self.active].panels.keys().cloned().collect();
            names.extend(look.capture_windows.keys().cloned());
            ui.add_enabled_ui(!names.is_empty(), |ui| {
                ui.menu_button("Capture windows", |ui| {
                    for name in &names {
                        let mut out = look.is_popped_out(name);
                        if ui
                            .checkbox(&mut out, format!("{name} in its own window"))
                            .changed()
                        {
                            look.set_popped_out(name, out);
                        }
                    }
                });
            });
            ui.separator();
            ui.label("Colors");
            for (name, _) in Palette::PRESETS {
                ui.radio_value(&mut look.palette, name.to_string(), name);
            }
            ui.checkbox(&mut look.bold_is_bright, "Show bold colors as bright");
            ui.separator();
            ui.label("Text encoding (this session)");
            let current = self.sessions[self.active].terminal.encoding();
            for encoding in Encoding::ALL {
                if ui.radio(current == encoding, encoding.label()).clicked() {
                    self.sessions[self.active].set_encoding(encoding);
                }
            }
        });
        if ui.button("Settings").clicked() {
            let profile = self.sessions[self.active].profile.clone();
            self.settings_window
                .open_profile(&self.settings, profile.as_deref());
        }
    }

    fn connection_bar(&mut self, ui: &mut egui::Ui) {
        let settings = &mut self.settings;
        let session = &mut self.sessions[self.active];
        let editable = session.state == ConnectionState::Disconnected;
        ui.horizontal(|ui| {
            ui.add_enabled_ui(editable, |ui| {
                let label = session
                    .profile
                    .clone()
                    .unwrap_or_else(|| "Quick connect".into());
                egui::ComboBox::from_id_salt("profile_picker")
                    .selected_text(label)
                    .width(150.0)
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_label(session.profile.is_none(), "Quick connect")
                            .clicked()
                        {
                            session.profile = None;
                        }
                        for profile in &settings.profiles {
                            let chosen = session.profile.as_deref() == Some(profile.name.as_str());
                            if ui
                                .selectable_label(
                                    chosen,
                                    format!("{}  ({})", profile.name, profile.address()),
                                )
                                .clicked()
                            {
                                session.use_profile(profile);
                            }
                        }
                    });
            });
            // Example text shows while a field is empty and not focused, so
            // clicking into it gives a truly blank field.
            let host_id = egui::Id::new("host_input");
            let port_id = egui::Id::new("port_input");
            let example = |id: egui::Id, text: &'static str| {
                if ui.memory(|m| m.has_focus(id)) {
                    ""
                } else {
                    text
                }
            };
            let (host_hint, port_hint) = (example(host_id, "localhost"), example(port_id, "4000"));
            ui.label("Host");
            let host = ui.add_enabled(
                editable,
                egui::TextEdit::singleline(&mut session.host)
                    .id(host_id)
                    .hint_text(host_hint)
                    .desired_width(170.0),
            );
            ui.label("Port");
            let port = ui.add_enabled(
                editable,
                egui::TextEdit::singleline(&mut session.port)
                    .id(port_id)
                    .hint_text(port_hint)
                    .desired_width(55.0),
            );
            ui.add_enabled(editable, egui::Checkbox::new(&mut session.tls, "TLS"))
                .on_hover_text(
                    "Encrypt the connection. Use the game's TLS port \
                     (often different from its Telnet port).",
                );
            if host.changed() || port.changed() {
                // Typing a different address leaves the profile.
                let matches_profile = session.profile(settings).is_some_and(|p| {
                    p.host == session.host.trim() && p.port.to_string() == session.port.trim()
                });
                if !matches_profile {
                    session.profile = None;
                }
            }
            let enter = (host.lost_focus() || port.lost_focus())
                && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let mut connect = false;
            match session.state {
                ConnectionState::Disconnected => {
                    connect = ui.button("Connect").clicked() || enter;
                    if session.profile.is_none()
                        && !session.host.trim().is_empty()
                        && ui
                            .button("Save as profile")
                            .on_hover_text("Remember this server in your profiles")
                            .clicked()
                    {
                        let port = session.port.trim().parse().unwrap_or(23);
                        let host = session.host.trim().to_string();
                        let name = if settings.profiles.iter().any(|p| p.name == host) {
                            format!("{host}:{port}")
                        } else {
                            host.clone()
                        };
                        let mut profile = Profile::new(&name, &host, port);
                        profile.tls = session.tls;
                        session.use_profile(&profile);
                        settings.profiles.push(profile);
                    }
                }
                ConnectionState::Connecting => {
                    if ui.button("Cancel").clicked() {
                        session.disconnect();
                    }
                    ui.spinner();
                }
                ConnectionState::Connected => {
                    if ui.button("Disconnect").clicked() {
                        session.disconnect();
                    }
                }
            }
            ui.separator();
            ui.label(&session.status);
            protocol_badges(ui, session);
            if connect {
                session.connect(&self.runtime, &self.ctx, settings, self.window_size);
            }
        });
    }

    fn tab_bar(&mut self, ui: &mut egui::Ui) {
        let mut close = None;
        ui.horizontal(|ui| {
            for (index, session) in self.sessions.iter_mut().enumerate() {
                // Status dot, drawn (the default fonts have no circle glyph).
                let color = match session.state {
                    ConnectionState::Connected => egui::Color32::from_rgb(80, 200, 60),
                    ConnectionState::Connecting => egui::Color32::from_rgb(215, 175, 0),
                    ConnectionState::Disconnected => ui.visuals().weak_text_color(),
                };
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                ui.painter().circle_filled(rect.center(), 4.0, color);
                let mut title = egui::RichText::new(&session.name);
                if session.unread {
                    title = title.strong();
                }
                if ui
                    .selectable_label(index == self.active, title)
                    .on_hover_text(format!("{}:{}", session.host, session.port))
                    .clicked()
                {
                    self.active = index;
                    session.unread = false;
                    session.focus_command = true;
                }
                if ui.small_button("×").on_hover_text("Close tab").clicked() {
                    close = Some(index);
                }
                ui.separator();
            }
            if ui.button("+").on_hover_text("New tab").clicked() {
                self.new_tab();
            }
        });
        if let Some(index) = close {
            self.close_tab(index);
        }
    }

    fn command_bar(&mut self, ui: &mut egui::Ui) {
        let settings = self.settings.clone();
        let session = &mut self.sessions[self.active];
        let connected = session.is_connected();
        let input_id = egui::Id::new(COMMAND_INPUT);
        // Up/Down browse history while the command box has focus.
        if connected && ui.memory(|m| m.has_focus(input_id)) && !session.remote_echo {
            let up = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp));
            let down = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown));
            let recalled = if up {
                session.history.older(&session.command)
            } else if down {
                session.history.newer()
            } else {
                None
            };
            if let Some(text) = recalled {
                session.command = text;
                move_cursor_to_end(ui.ctx(), input_id, session.command.chars().count());
            }
        }
        // Optionally match the output's font size so typed text and
        // server text look the same.
        let font = if settings.appearance.input_matches_font {
            egui::FontId::monospace(settings.appearance.font_size)
        } else {
            egui::TextStyle::Monospace.resolve(ui.style())
        };
        ui.horizontal(|ui| {
            let prompt = if session.remote_echo { "🔒" } else { ">" };
            ui.label(egui::RichText::new(prompt).font(font.clone()));
            let response = ui.add_enabled(
                connected,
                egui::TextEdit::singleline(&mut session.command)
                    .id(input_id)
                    .password(session.remote_echo)
                    .font(font)
                    .desired_width(ui.available_width() - 60.0)
                    .hint_text(if session.remote_echo {
                        "Hidden input (server echo)"
                    } else {
                        "Enter a command...  (Up/Down: history, ; separates commands)"
                    }),
            );
            let enter = response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let clicked = ui
                .add_enabled(connected, egui::Button::new("Send"))
                .clicked();
            if connected && (enter || clicked) {
                session.submit(&settings);
                session.focus_command = true;
            }
            // Typing goes to the command line unless another widget has focus.
            let nothing_focused = ui.memory(|m| m.focused().is_none());
            if connected && (session.focus_command || nothing_focused) {
                response.request_focus();
                session.focus_command = false;
            }
        });
    }

    fn search_bar(&mut self, ui: &mut egui::Ui) {
        let session = &mut self.sessions[self.active];
        let search = &mut session.search;
        let id = egui::Id::new(SEARCH_INPUT);
        ui.horizontal(|ui| {
            ui.label("Find");
            let response = ui.add(
                egui::TextEdit::singleline(&mut search.query)
                    .id(id)
                    .desired_width(220.0)
                    .hint_text("text in scrollback"),
            );
            if search.focus {
                response.request_focus();
                search.focus = false;
            }
            if response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                // Enter goes to older matches (up); Shift+Enter to newer.
                let newer = ui.input(|i| i.modifiers.shift);
                search.step(newer);
                response.request_focus();
            }
            ui.checkbox(&mut search.match_case, "Match case");
            search.refresh(&session.terminal);
            if ui
                .button("Older")
                .on_hover_text("Previous match (Enter)")
                .clicked()
            {
                search.step(false);
            }
            if ui
                .button("Newer")
                .on_hover_text("Next match (Shift+Enter)")
                .clicked()
            {
                search.step(true);
            }
            if search.matches.is_empty() {
                if !search.query.is_empty() {
                    ui.weak("no matches");
                }
            } else {
                ui.label(format!(
                    "{} of {}",
                    search.current + 1,
                    search.matches.len()
                ));
            }
            if ui.button("Close").clicked() {
                search.open = false;
            }
        });
    }

    fn side_panel(&mut self, ctx: &egui::Context) -> Option<LinkAction> {
        let session = &mut self.sessions[self.active];
        // Popped-out panels live in their own windows, not here.
        let popped_names: BTreeSet<String> = self
            .settings
            .appearance
            .capture_windows
            .iter()
            .filter(|(_, w)| w.open)
            .map(|(name, _)| name.clone())
            .collect();
        let docked = |name: &String| !popped_names.contains(name);
        if !self.settings.appearance.show_side_panel
            || (session.data.is_empty() && !session.panels.keys().any(docked))
        {
            return None;
        }
        let mut action = None;
        let look = &mut self.settings.appearance;
        let side = look.side_panel_position;
        let at_end = look.side_panel_align == PanelAlign::End;
        let layout = StatusLayout {
            horizontal: side.is_horizontal(),
            details: look.show_status_details,
            // Left/right sides, bottom corner: build from the bottom up.
            bottom_up: at_end && !side.is_horizontal(),
        };
        // Width the bars want side by side, for the right-hand corner of a
        // top/bottom panel (worked out before the prefs are borrowed).
        let spacing = ctx.style().spacing.item_spacing.x;
        let natural_width = session.data.natural_width(spacing, &look.hidden_gauges);
        let mut prefs = GaugePrefs {
            colors: &mut look.gauge_colors,
            hidden: &mut look.hidden_gauges,
        };
        let popped = &mut look.capture_windows;
        let panel_view = &mut self.panel_view;
        let contents = |ui: &mut egui::Ui| {
            let mut tabs = |ui: &mut egui::Ui, session: &mut Session| {
                ui.horizontal_wrapped(|ui| {
                    if !session.data.is_empty() {
                        ui.selectable_value(&mut session.side_tab, "Status".to_string(), "Status");
                    }
                    for name in session.panels.keys().filter(|name| docked(name)) {
                        ui.selectable_value(&mut session.side_tab, name.clone(), name);
                    }
                    let on_capture =
                        session.panels.contains_key(&session.side_tab) && docked(&session.side_tab);
                    if on_capture
                        && ui
                            .small_button("Pop out")
                            .on_hover_text("Open this panel in its own window")
                            .clicked()
                    {
                        popped.entry(session.side_tab.clone()).or_default().open = true;
                        session.side_tab = "Status".into();
                    }
                });
            };
            let mut body = |ui: &mut egui::Ui, session: &mut Session| {
                if let Some(panel) = session
                    .panels
                    .get(&session.side_tab)
                    .filter(|_| docked(&session.side_tab))
                {
                    action = panel_view.show(ui, panel, &Highlights::default()).action;
                } else {
                    session.data.show(ui, &mut prefs, layout);
                }
            };
            if layout.bottom_up {
                // Added in reverse: the body lands at the bottom, the tabs
                // above it, so it still reads tabs-then-body. The body goes
                // first, so it must not take the whole height (a capture
                // panel or the details tree would): it gets what is left
                // after room for the tab row, measured last frame since the
                // tabs can wrap onto several rows.
                let tabs_id = ui.id().with("side_tabs_height");
                let tabs_height = ui
                    .data(|d| d.get_temp::<f32>(tabs_id))
                    .unwrap_or(ui.spacing().interact_size.y);
                // Separator (6) plus the gaps around it and the tabs.
                let reserve = tabs_height + 6.0 + 3.0 * ui.spacing().item_spacing.y;
                let body_height = (ui.available_height() - reserve).max(0.0);
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                    let width = ui.available_width();
                    ui.allocate_ui_with_layout(
                        egui::vec2(width, body_height),
                        egui::Layout::bottom_up(egui::Align::Min),
                        |ui| {
                            ui.set_max_height(body_height);
                            body(ui, session);
                        },
                    );
                    ui.separator();
                    let tabs_rect = ui.scope(|ui| tabs(ui, session)).response.rect;
                    if (tabs_rect.height() - tabs_height).abs() > 0.5 {
                        ui.data_mut(|d| d.insert_temp(tabs_id, tabs_rect.height()));
                        ui.ctx().request_repaint();
                    }
                });
            } else if at_end {
                // Top/bottom edge, right corner: park a block on the right.
                let available = ui.available_width();
                let width = natural_width.clamp(300.0_f32.min(available), available);
                ui.horizontal_top(|ui| {
                    ui.add_space((available - width - spacing).max(0.0));
                    ui.vertical(|ui| {
                        ui.set_width(width);
                        tabs(ui, session);
                        ui.separator();
                        body(ui, session);
                    });
                });
            } else {
                tabs(ui, session);
                ui.separator();
                body(ui, session);
            }
        };
        // Each side gets its own id so it remembers its own size.
        match side {
            PanelSide::Left => {
                egui::SidePanel::left("side_panel_left")
                    .resizable(true)
                    .default_width(300.0)
                    .show(ctx, contents);
            }
            PanelSide::Right => {
                egui::SidePanel::right("side_panel")
                    .resizable(true)
                    .default_width(300.0)
                    .show(ctx, contents);
            }
            PanelSide::Top => {
                egui::TopBottomPanel::top("side_panel_top")
                    .resizable(true)
                    .default_height(180.0)
                    .show(ctx, contents);
            }
            PanelSide::Bottom => {
                egui::TopBottomPanel::bottom("side_panel_bottom")
                    .resizable(true)
                    .default_height(180.0)
                    .show(ctx, contents);
            }
        }
        action
    }
}

/// Puts the text cursor at `chars` in a text edit (after recalling history).
fn move_cursor_to_end(ctx: &egui::Context, id: egui::Id, chars: usize) {
    if let Some(mut state) = egui::TextEdit::load_state(ctx, id) {
        let cursor = egui::text::CCursor::new(chars);
        state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::one(cursor)));
        state.store(ctx, id);
    }
}

fn protocol_badges(ui: &mut egui::Ui, session: &Session) {
    let status = &session.protocol_status;
    let badge = |ui: &mut egui::Ui, on: bool, text: &str, tip: &str| {
        if on {
            ui.label(egui::RichText::new(text).small().strong())
                .on_hover_text(tip);
        }
    };
    badge(
        ui,
        status.compressing,
        "MCCP",
        "Server output is compressed",
    );
    badge(ui, status.gmcp, "GMCP", "Receiving GMCP data");
    badge(ui, status.msdp, "MSDP", "Receiving MSDP data");
    badge(ui, status.mxp, "MXP", "MXP tags and links enabled");
    if let Some(version) = &status.tls {
        let (text, tip) = if session.tls_accept_any {
            (
                "TLS!",
                format!("Encrypted ({version}), but the server's certificate was not checked"),
            )
        } else {
            (
                "TLS",
                format!("Encrypted ({version}), certificate verified"),
            )
        };
        badge(ui, true, text, &tip);
    }
    if let Some(charset) = &status.charset {
        badge(ui, true, charset, "Character set agreed with the server");
    }
    badge(
        ui,
        session.is_logging(),
        "LOG",
        "This session is being logged to a file",
    );
}

impl eframe::App for MuddyApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let settings = self.settings.clone();
        for (index, session) in self.sessions.iter_mut().enumerate() {
            if session.poll(&settings) && index != self.active {
                session.unread = true;
            }
        }

        // Ctrl+F opens search; Escape closes it.
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::F)) {
            let search = &mut self.session().search;
            search.open = true;
            search.focus = true;
        }
        if self.session().search.open && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.session().search.open = false;
            self.session().focus_command = true;
        }

        egui::TopBottomPanel::top("menu_bar").show(ctx, |ui| {
            ui.horizontal(|ui| self.menu_bar(ui));
        });
        egui::TopBottomPanel::top("tab_bar").show(ctx, |ui| self.tab_bar(ui));
        egui::TopBottomPanel::top("connection_bar").show(ctx, |ui| self.connection_bar(ui));
        if let Some(notice) = self.notice.clone() {
            egui::TopBottomPanel::top("notice").show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.colored_label(ui.visuals().warn_fg_color, notice);
                    if ui.small_button("Dismiss").clicked() {
                        self.notice = None;
                    }
                });
            });
        }
        // egui gives each panel whatever space is left when it is added. The
        // side panel first means the command line only spans the output.
        let input_under_output = self.settings.appearance.input_under_output;
        let mut panel_action = None;
        if input_under_output {
            panel_action = self.side_panel(ctx);
        }
        egui::TopBottomPanel::bottom("command_bar").show(ctx, |ui| self.command_bar(ui));
        if self.session().search.open {
            egui::TopBottomPanel::bottom("search_bar").show(ctx, |ui| self.search_bar(ui));
        }
        if !input_under_output {
            panel_action = self.side_panel(ctx);
        }

        let session = &mut self.sessions[self.active];
        let search = &mut session.search;
        let highlights = if search.open {
            let scroll_to = search
                .jump
                .then(|| search.current_match().map(|m| m.line))
                .flatten();
            search.jump = false;
            Highlights {
                matches: &search.matches,
                current: Some(search.current),
                scroll_to,
            }
        } else {
            Highlights::default()
        };
        let view = &mut self.view;
        let terminal = &session.terminal;
        let output = egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ctx, |ui| view.show(ui, terminal, &highlights))
            .inner;
        self.report_window_size(output.size);
        if let Some(action) = output.action.or(panel_action) {
            self.link_action(action);
        }

        // Capture panels popped out into their own windows.
        let popout_action = self.popouts.show(
            ctx,
            &mut self.settings.appearance.capture_windows,
            &self.sessions[self.active].panels,
            &self.panel_view,
        );
        if let Some(action) = popout_action {
            self.link_action(action);
        }
        let profile = self.sessions[self.active].profile.clone();
        self.capture_dialog
            .show(ctx, &mut self.settings, profile.as_deref());

        let save_now = self.settings_window.show(ctx, &mut self.settings);
        self.sync_settings();
        if save_now {
            let ok = self.save_settings();
            self.settings_window.saved(ok);
        }
        let title = format!("Muddy — {}", self.sessions[self.active].name);
        ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if self.dirty_since.is_some() || self.settings != self.applied {
            self.save_settings();
        }
        for session in &mut self.sessions {
            session.stop_log();
        }
    }
}
