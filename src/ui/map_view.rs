//! The Map side tab: draws the rooms of one level of the session's map,
//! centred on the player. Drag to pan, scroll to zoom, hover for details.

use eframe::egui;
use egui::{Color32, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Vec2};

use muddy::mapper::{
    Location, Position, Room, RoomId, RouteRecorder, WorldMap, direction_offset, speedwalk,
};

/// Grid square size in points at zoom 1.
const CELL: f32 = 26.0;
const MIN_ZOOM: f32 = 0.3;
const MAX_ZOOM: f32 = 3.0;
/// The current room's outline: the client's highlight orange.
const CURRENT: Color32 = Color32::from_rgb(255, 140, 0);
const EXIT: Color32 = Color32::from_rgb(150, 150, 150);
/// An exit to a room not visited yet.
const EXIT_UNKNOWN: Color32 = Color32::from_rgb(90, 90, 90);
const NOTE: Color32 = Color32::from_rgb(240, 210, 60);
const RECORDING: Color32 = Color32::from_rgb(220, 50, 50);

/// A button press on the Map tab, carried out by the session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MapAction {
    StartRecording,
    /// Save the route being recorded under this name.
    SaveRecording(String),
    CancelRecording,
    /// Send a saved location's commands (by key: folder and name).
    Go(String),
    /// Delete a saved location (by key).
    Delete(String),
    /// Make a folder for routes.
    NewFolder(String),
    /// Remove an empty folder.
    RemoveFolder(String),
    /// File every unfiled route into this folder.
    FileUnfiled(String),
    /// Walk to the clicked room by the shortest known way.
    WalkTo(RoomId),
    /// Pull other computers' maps, merge, then push this one.
    SyncNow,
    /// Stop the walk in progress.
    StopWalk,
    /// Replace the route with key `original` with an edited one.
    Edit {
        original: String,
        location: Location,
    },
    /// Save routes read from a directions help page. With `keep_existing`,
    /// routes whose folder and name are already taken are skipped.
    Import {
        locations: Vec<Location>,
        keep_existing: bool,
    },
}

/// A saved route open in the editor.
#[derive(Debug, Clone)]
struct RouteEdit {
    /// The route's key (folder and name) when the editor opened.
    original: String,
    name: String,
    folder: String,
    note: String,
    /// One command per line.
    commands: String,
}

/// The Import directions window's text and choices.
#[derive(Debug, Clone)]
struct ImportDraft {
    page: String,
    keep_existing: bool,
    /// Folder to file the routes in; `None` uses the city the page names.
    folder: Option<String>,
    /// Begin routes with `recall` (right for your hometown's page).
    recall: bool,
    /// Walk from the city's recall to where the page's directions begin;
    /// `None` uses what the page says.
    start_walk: Option<String>,
}

impl ImportDraft {
    fn new() -> Self {
        Self {
            page: String::new(),
            keep_existing: true,
            folder: None,
            recall: true,
            start_walk: None,
        }
    }
}

impl RouteEdit {
    fn commands(&self) -> Vec<String> {
        self.commands
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_string)
            .collect()
    }
}

/// Pan, zoom and follow state of the map tab.
#[derive(Debug, Clone)]
pub struct MapView {
    /// Grid position at the centre of the view.
    center: Vec2,
    /// Level shown when not following the player.
    level: i32,
    zoom: f32,
    /// Keep the player's room in the centre.
    follow: bool,
    /// Name typed for the route being recorded.
    route_name: String,
    /// The saved route being edited, if the editor is open.
    editing: Option<RouteEdit>,
    /// The Import directions window, if open.
    importing: Option<ImportDraft>,
    /// Show what the colors and marks mean.
    show_legend: bool,
    /// Name typed for a new folder in the Locations menu.
    new_folder: String,
}

impl Default for MapView {
    fn default() -> Self {
        Self {
            center: Vec2::ZERO,
            level: 0,
            zoom: 1.0,
            follow: true,
            route_name: String::new(),
            editing: None,
            importing: None,
            show_legend: false,
            new_folder: String::new(),
        }
    }
}

impl MapView {
    /// Draws the tab. `here` is this tab's character's room (the map may be
    /// shared with an alt's tab); `recorder` the route being recorded;
    /// `walking` the walk in progress as (where to, steps sent, total).
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        map: &WorldMap,
        here: Option<RoomId>,
        recorder: Option<&RouteRecorder>,
        walking: Option<(String, usize, usize)>,
    ) -> Option<MapAction> {
        if map.is_empty() {
            ui.weak(
                "No rooms yet. The map fills in as you walk, on MUDs that send GMCP Room.Info.",
            );
            return None;
        }
        let mut action = None;
        let current = here.and_then(|id| map.room(id));
        if self.follow
            && let Some(room) = current
        {
            self.center = grid(room.position);
            self.level = room.position.z;
        }

        ui.horizontal_wrapped(|ui| {
            if ui
                .selectable_label(self.follow, "Follow")
                .on_hover_text("Keep your room in the middle")
                .clicked()
            {
                self.follow = !self.follow;
            }
            if ui.small_button("-").on_hover_text("Zoom out").clicked() {
                self.zoom = (self.zoom / 1.25).max(MIN_ZOOM);
            }
            if ui.small_button("+").on_hover_text("Zoom in").clicked() {
                self.zoom = (self.zoom * 1.25).min(MAX_ZOOM);
            }
            if !self.follow {
                if ui
                    .small_button("Up")
                    .on_hover_text("Show the level above")
                    .clicked()
                {
                    self.level += 1;
                }
                if ui
                    .small_button("Down")
                    .on_hover_text("Show the level below")
                    .clicked()
                {
                    self.level -= 1;
                }
            }
            if self.level != 0 {
                ui.label(format!("Level {}", self.level));
            }
            ui.weak(format!("{} rooms", map.len()));
            if ui
                .selectable_label(self.show_legend, "Legend")
                .on_hover_text("What the colors and marks mean")
                .clicked()
            {
                self.show_legend = !self.show_legend;
            }
            if ui
                .small_button("Sync")
                .on_hover_text(
                    "Pull your other computers' maps, then push this one \
                     (set the sync folder in Settings > Input & display)",
                )
                .clicked()
            {
                action = Some(MapAction::SyncNow);
            }
        });
        if let Some((to, sent, total)) = walking {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(CURRENT, format!("Walking to {to}: {sent} of {total}"));
                if ui
                    .button("Stop")
                    .on_hover_text(
                        "Stop here; the remaining steps are not sent. \
                         Escape or typing any command also stops it.",
                    )
                    .clicked()
                {
                    action = Some(MapAction::StopWalk);
                }
            });
        }
        if self.show_legend {
            legend(ui, map);
        }
        if let Some(room) = current {
            ui.label(egui::RichText::new(&room.name).strong())
                .on_hover_text(format!("Room {} in {}", room.id, room.area));
        }
        if let Some(chosen) = self.locations_row(ui, map, recorder) {
            action = Some(chosen);
        }
        if let Some(chosen) = self.route_editor(ui.ctx(), map) {
            action = Some(chosen);
        }
        if let Some(chosen) = self.import_window(ui.ctx(), map) {
            action = Some(chosen);
        }

        let size = ui.available_size().max(Vec2::splat(40.0));
        let (response, painter) = ui.allocate_painter(size, Sense::click_and_drag());
        let rect = response.rect;
        painter.rect_filled(rect, 2.0, Color32::from_rgb(16, 16, 18));
        let cell = CELL * self.zoom;

        if response.dragged() {
            let delta = response.drag_delta() / cell;
            // Screen y points down, grid y points north.
            self.center -= Vec2::new(delta.x, -delta.y);
            self.follow = false;
        }
        if response.hovered() {
            let scroll = ui.input(|input| input.smooth_scroll_delta.y);
            if scroll != 0.0 {
                self.zoom = (self.zoom * (scroll * 0.002).exp()).clamp(MIN_ZOOM, MAX_ZOOM);
            }
        }

        let to_screen = |position: Vec2| -> Pos2 {
            rect.center() + Vec2::new(position.x - self.center.x, self.center.y - position.y) * cell
        };
        let level: Vec<&Room> = map
            .rooms()
            .filter(|room| room.position.z == self.level)
            .filter(|room| rect.expand(cell).contains(to_screen(grid(room.position))))
            .collect();

        // Exits first, so the rooms are drawn over the line ends.
        for room in &level {
            let from = to_screen(grid(room.position));
            for (direction, target) in &room.exits {
                let Some((dx, dy, dz)) = direction_offset(direction) else {
                    continue;
                };
                if dz != 0 {
                    continue;
                }
                let step = Vec2::new(dx as f32, -(dy as f32));
                match map.room(*target) {
                    Some(other) if other.position.z == self.level => {
                        let to = to_screen(grid(other.position));
                        // A neighbour that is not where the exit points
                        // (a bent or one-way passage): draw it dimmer.
                        let straight = room.position.offset((dx, dy, 0)) == Some(other.position);
                        let color = if straight { EXIT } else { EXIT_UNKNOWN };
                        painter.line_segment([from, to], Stroke::new(1.5_f32, color));
                    }
                    Some(_) => {
                        painter.line_segment(
                            [from, from + step * cell * 0.5],
                            Stroke::new(1.5_f32, EXIT),
                        );
                    }
                    None => {
                        painter.line_segment(
                            [from, from + step * cell * 0.45],
                            Stroke::new(1.0_f32, EXIT_UNKNOWN),
                        );
                    }
                }
            }
        }

        let half = cell * 0.3;
        let mut hovered = Vec::new();
        let pointer = response.hover_pos();
        for room in &level {
            let middle = to_screen(grid(room.position));
            let square = Rect::from_center_size(middle, Vec2::splat(half * 2.0));
            let [r, g, b] = terrain_color(&room.environment);
            painter.rect_filled(square, 2.0, Color32::from_rgb(r, g, b));
            let is_current = current.is_some_and(|c| c.id == room.id);
            let outline = if is_current {
                Stroke::new(2.5_f32, CURRENT)
            } else {
                Stroke::new(1.0_f32, Color32::from_rgb(30, 30, 30))
            };
            painter.rect_stroke(square, 2.0, outline, StrokeKind::Outside);

            // Up and down exits: small triangles in the right-hand corners.
            let marker = half * 0.45;
            for (direction, up) in [("up", true), ("down", false)] {
                if room.exits.contains_key(direction) {
                    let tip = if up {
                        square.right_top() + Vec2::new(-marker, marker * 0.2)
                    } else {
                        square.right_bottom() + Vec2::new(-marker, -marker * 0.2)
                    };
                    let base = if up { marker } else { -marker };
                    painter.add(Shape::convex_polygon(
                        vec![
                            tip,
                            tip + Vec2::new(-marker * 0.6, base),
                            tip + Vec2::new(marker * 0.6, base),
                        ],
                        Color32::WHITE,
                        Stroke::NONE,
                    ));
                }
            }
            // Exits that are not compass directions (in, out, portal).
            if room.exits.keys().any(|d| direction_offset(d).is_none()) {
                painter.circle_filled(
                    square.left_top() + Vec2::splat(marker * 0.6),
                    marker * 0.35,
                    Color32::WHITE,
                );
            }
            if !room.note.is_empty() {
                painter.circle_filled(
                    square.left_bottom() + Vec2::new(marker * 0.6, -marker * 0.6),
                    marker * 0.4,
                    NOTE,
                );
            }
            if pointer.is_some_and(|p| square.expand(2.0).contains(p)) {
                hovered.push(*room);
            }
        }

        // Click a room to walk there (a drag to pan is not a click).
        if response.clicked()
            && let Some(room) = hovered.first()
            && current.is_none_or(|c| c.id != room.id)
        {
            action = Some(MapAction::WalkTo(room.id));
        }
        if !hovered.is_empty() {
            response.on_hover_ui_at_pointer(|ui| {
                for (index, room) in hovered.iter().enumerate() {
                    if index > 0 {
                        ui.separator();
                    }
                    room_details(ui, room);
                    if index == 0
                        && let Some(hint) = walk_hint(map, current.map(|c| c.id), room.id)
                    {
                        ui.weak(hint);
                    }
                }
            });
        }
        action
    }

    /// The window for editing a saved route's name and commands.
    fn route_editor(&mut self, ctx: &egui::Context, map: &WorldMap) -> Option<MapAction> {
        let edit = self.editing.as_mut()?;
        // The route was deleted meanwhile (or the session changed).
        let Some(saved) = map.location(&edit.original) else {
            self.editing = None;
            return None;
        };
        let mut action = None;
        let mut open = true;
        let mut done = false;
        egui::Window::new("Edit location")
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_width(320.0)
            .show(ctx, |ui| {
                egui::Grid::new("route_editor_fields")
                    .num_columns(2)
                    .show(ui, |ui| {
                        ui.label("Name");
                        ui.text_edit_singleline(&mut edit.name);
                        ui.end_row();
                        ui.label("Folder");
                        egui::ComboBox::from_id_salt("route_editor_folder")
                            .selected_text(if edit.folder.is_empty() {
                                "Unfiled".to_string()
                            } else {
                                edit.folder.clone()
                            })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut edit.folder, String::new(), "Unfiled");
                                for folder in map.folders() {
                                    let label = folder.clone();
                                    ui.selectable_value(&mut edit.folder, folder, label);
                                }
                            });
                        ui.end_row();
                        ui.label("Note");
                        ui.add(
                            egui::TextEdit::singleline(&mut edit.note)
                                .hint_text("e.g. Levels 5-15, read the sign"),
                        );
                        ui.end_row();
                    });
                ui.label("Commands, one per line, sent in order:");
                ui.add(
                    egui::TextEdit::multiline(&mut edit.commands)
                        .desired_rows(10)
                        .desired_width(f32::INFINITY)
                        .hint_text("recall\nsouth\nunlock gate\nopen south\nsouth"),
                );
                let commands = edit.commands();
                let problem = if edit.name.trim().is_empty() {
                    Some("Needs a name")
                } else if commands.is_empty() {
                    Some("Needs at least one command")
                } else if map.location_key_taken(
                    &muddy::mapper::location_key(&edit.folder, &edit.name),
                    &edit.original,
                ) {
                    Some("That folder already has a location with that name")
                } else {
                    None
                };
                if let Some(problem) = problem {
                    ui.weak(problem);
                }
                if !commands
                    .first()
                    .is_some_and(|c| c.to_lowercase().starts_with("recall"))
                {
                    ui.weak("Tip: starting with recall lets Go work from anywhere.");
                }
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(problem.is_none(), egui::Button::new("Save"))
                        .clicked()
                    {
                        action = Some(MapAction::Edit {
                            original: edit.original.clone(),
                            location: Location {
                                name: edit.name.trim().to_string(),
                                from: saved.from,
                                to: saved.to,
                                commands,
                                note: edit.note.trim().to_string(),
                                folder: edit.folder.trim().to_string(),
                            },
                        });
                        done = true;
                    }
                    if ui.button("Cancel").clicked() {
                        done = true;
                    }
                });
            });
        if done || !open {
            self.editing = None;
        }
        action
    }

    /// The window for pasting a MUD directions help page (`help
    /// chester_dirs` and the like) and saving its routes as locations.
    fn import_window(&mut self, ctx: &egui::Context, map: &WorldMap) -> Option<MapAction> {
        let draft = self.importing.as_mut()?;
        let imported = speedwalk::import_directions(&draft.page);
        let folder = draft
            .folder
            .clone()
            .unwrap_or_else(|| imported.city.clone().unwrap_or_default());
        let start_walk_text = draft
            .start_walk
            .clone()
            .unwrap_or_else(|| imported.start_walk.clone().unwrap_or_default());
        let start_walk = if start_walk_text.trim().is_empty() {
            Ok(Vec::new())
        } else {
            speedwalk::expand(&start_walk_text)
        };
        let locations: Vec<Location> = imported
            .routes
            .iter()
            .map(|route| {
                route.to_location(
                    &folder,
                    draft.recall,
                    start_walk.as_deref().unwrap_or_default(),
                )
            })
            .collect();
        let mut action = None;
        let mut open = true;
        let mut done = false;
        egui::Window::new("Import directions")
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_width(460.0)
            .show(ctx, |ui| {
                ui.label(
                    "Paste a directions help page. Each line like \
                     \"(5-15) Moonlit Lake - 2s6e3n\" becomes a location in the folder \
                     below; one starting \"[Somewhere]\" starts there instead.",
                );
                egui::ScrollArea::vertical()
                    .id_salt("import_page")
                    .max_height(220.0)
                    .show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(&mut draft.page)
                                .desired_rows(10)
                                .desired_width(f32::INFINITY)
                                .font(egui::TextStyle::Monospace)
                                .hint_text("(5-15)  Moonlit Lake  - 2s6e3n"),
                        );
                    });
                egui::Grid::new("import_options")
                    .num_columns(2)
                    .show(ui, |ui| {
                        ui.label("Folder");
                        let mut chosen = folder.clone();
                        if ui
                            .add(
                                egui::TextEdit::singleline(&mut chosen)
                                    .hint_text("Unfiled")
                                    .desired_width(160.0),
                            )
                            .on_hover_text("Usually the city the page is for")
                            .changed()
                        {
                            draft.folder = Some(chosen);
                        }
                        ui.end_row();
                        ui.label("");
                        ui.checkbox(&mut draft.recall, "Start each route with recall")
                            .on_hover_text(
                                "Recall takes you to your hometown. Tick this for your \
                                 hometown's page; untick it for other cities, and stand at \
                                 that city's recall before you click Go.",
                            );
                        ui.end_row();
                        ui.label("From recall");
                        let mut walk = start_walk_text.clone();
                        if ui
                            .add(
                                egui::TextEdit::singleline(&mut walk)
                                    .hint_text("nothing: routes start at recall")
                                    .desired_width(200.0),
                            )
                            .on_hover_text(
                                "The walk from the city's recall to where the page's \
                                 directions begin (e.g. a gate). Added before those routes.",
                            )
                            .changed()
                        {
                            draft.start_walk = Some(walk);
                        }
                        ui.end_row();
                    });
                if let Err(error) = &start_walk {
                    ui.colored_label(RECORDING, format!("From recall: {error}"));
                }
                ui.separator();
                let taken = locations
                    .iter()
                    .filter(|l| map.location(&l.key()).is_some())
                    .count();
                ui.label(format!("{} routes found", locations.len()));
                egui::ScrollArea::vertical()
                    .id_salt("import_preview")
                    .max_height(200.0)
                    .show(ui, |ui| {
                        for location in &locations {
                            let mut line =
                                format!("{}: {} commands", location.name, location.commands.len());
                            if !location.note.is_empty() {
                                line.push_str(&format!(" ({})", location.note));
                            }
                            if map.location(&location.key()).is_some() {
                                line.push_str(if draft.keep_existing {
                                    " [yours kept]"
                                } else {
                                    " [replaces yours]"
                                });
                            }
                            ui.label(line).on_hover_text(location.commands.join(", "));
                        }
                        for problem in &imported.problems {
                            ui.colored_label(RECORDING, format!("Not read: {problem}"));
                        }
                    });
                if taken > 0 {
                    ui.checkbox(
                        &mut draft.keep_existing,
                        format!("Keep my {taken} locations that have the same name"),
                    );
                }
                ui.horizontal(|ui| {
                    let ready = !locations.is_empty() && start_walk.is_ok();
                    if ui
                        .add_enabled(ready, egui::Button::new("Import"))
                        .on_disabled_hover_text(
                            "No routes found yet, or the From recall walk is not valid",
                        )
                        .clicked()
                    {
                        action = Some(MapAction::Import {
                            locations: locations.clone(),
                            keep_existing: draft.keep_existing,
                        });
                        done = true;
                    }
                    if ui.button("Cancel").clicked() {
                        done = true;
                    }
                });
            });
        if done || !open {
            self.importing = None;
        }
        action
    }

    /// One saved route in the Locations menu: Go, its name (hover: note),
    /// and Edit / Delete.
    fn location_row(&mut self, ui: &mut egui::Ui, location: &Location) -> Option<MapAction> {
        let mut action = None;
        ui.horizontal(|ui| {
            if ui
                .button("Go")
                .on_hover_text(location.commands.join(", "))
                .clicked()
            {
                action = Some(MapAction::Go(location.key()));
                ui.close();
            }
            let label = ui.label(&location.name);
            if !location.note.is_empty() {
                label.on_hover_text(&location.note);
            }
            ui.menu_button("...", |ui| {
                if ui.button("Edit").clicked() {
                    self.editing = Some(RouteEdit {
                        original: location.key(),
                        name: location.name.clone(),
                        folder: location.folder.clone(),
                        note: location.note.clone(),
                        commands: location.commands.join("\n"),
                    });
                    ui.close();
                }
                if ui.button(format!("Delete {}", location.name)).clicked() {
                    action = Some(MapAction::Delete(location.key()));
                    ui.close();
                }
            });
        });
        action
    }

    /// Record / save a route, or pick a saved location.
    fn locations_row(
        &mut self,
        ui: &mut egui::Ui,
        map: &WorldMap,
        recorder: Option<&RouteRecorder>,
    ) -> Option<MapAction> {
        let mut action = None;
        ui.horizontal_wrapped(|ui| match recorder {
            Some(recorder) => {
                let commands = recorder.commands();
                ui.colored_label(RECORDING, "REC")
                    .on_hover_text("Recording the commands you send");
                let sent = if commands.is_empty() {
                    "None yet".to_string()
                } else {
                    commands.join(", ")
                };
                ui.label(format!("{} commands", commands.len()))
                    .on_hover_text(sent);
                let field = ui.add(
                    egui::TextEdit::singleline(&mut self.route_name)
                        .hint_text("Name, e.g. Moonlit Lake")
                        .desired_width(140.0),
                );
                let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let ready = !self.route_name.trim().is_empty() && !commands.is_empty();
                let save = ui
                    .add_enabled(ready, egui::Button::new("Save"))
                    .on_hover_text("Save as a location you can walk again")
                    .on_disabled_hover_text("Needs a name and at least one command")
                    .clicked();
                if save || (enter && ready) {
                    action = Some(MapAction::SaveRecording(std::mem::take(
                        &mut self.route_name,
                    )));
                }
                if ui.button("Cancel").clicked() {
                    self.route_name.clear();
                    action = Some(MapAction::CancelRecording);
                }
            }
            None => {
                if ui
                    .button("Record route")
                    .on_hover_text(
                        "Keep the commands you send from now on (walking, unlock, open...) \
                         and save them as a location to walk again. Starting with recall \
                         makes a route that works from anywhere.",
                    )
                    .clicked()
                {
                    action = Some(MapAction::StartRecording);
                }
                if ui
                    .button("Import")
                    .on_hover_text(
                        "Make locations from a directions help page, e.g. help chester_dirs",
                    )
                    .clicked()
                {
                    self.importing = Some(ImportDraft::new());
                }
                let locations = map.locations();
                let folders = map.folders();
                ui.menu_button(format!("Locations ({})", locations.len()), |ui| {
                    let unfiled: Vec<&Location> = locations
                        .iter()
                        .filter(|l| l.folder.trim().is_empty())
                        .collect();
                    for folder in &folders {
                        let inside: Vec<&Location> = locations
                            .iter()
                            .filter(|l| l.folder.trim().eq_ignore_ascii_case(folder))
                            .collect();
                        ui.menu_button(format!("{folder} ({})", inside.len()), |ui| {
                            egui::ScrollArea::vertical()
                                .max_height(420.0)
                                .show(ui, |ui| {
                                    if inside.is_empty() {
                                        ui.weak("Empty");
                                    }
                                    for location in inside {
                                        if let Some(chosen) = self.location_row(ui, location) {
                                            action = Some(chosen);
                                        }
                                    }
                                });
                            ui.separator();
                            if !unfiled.is_empty()
                                && ui
                                    .button(format!("Move the {} unfiled here", unfiled.len()))
                                    .clicked()
                            {
                                action = Some(MapAction::FileUnfiled(folder.clone()));
                                ui.close();
                            }
                            let empty = !locations
                                .iter()
                                .any(|l| l.folder.trim().eq_ignore_ascii_case(folder));
                            if ui
                                .add_enabled(empty, egui::Button::new("Delete folder"))
                                .on_disabled_hover_text("Only empty folders can be deleted")
                                .clicked()
                            {
                                action = Some(MapAction::RemoveFolder(folder.clone()));
                                ui.close();
                            }
                        });
                    }
                    if !unfiled.is_empty() {
                        if !folders.is_empty() {
                            ui.separator();
                            ui.weak("Unfiled");
                        }
                        egui::ScrollArea::vertical()
                            .id_salt("unfiled_locations")
                            .max_height(320.0)
                            .show(ui, |ui| {
                                for location in unfiled {
                                    if let Some(chosen) = self.location_row(ui, location) {
                                        action = Some(chosen);
                                    }
                                }
                            });
                    }
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.new_folder)
                                .hint_text("New folder")
                                .desired_width(110.0),
                        );
                        if ui
                            .add_enabled(
                                !self.new_folder.trim().is_empty(),
                                egui::Button::new("Add"),
                            )
                            .clicked()
                        {
                            action =
                                Some(MapAction::NewFolder(std::mem::take(&mut self.new_folder)));
                        }
                    });
                });
            }
        });
        action
    }
}

fn grid(position: Position) -> Vec2 {
    Vec2::new(position.x as f32, position.y as f32)
}

/// What the map's colors and marks mean: the terrains this map actually
/// has (as the server names them), then the marks.
fn legend(ui: &mut egui::Ui, map: &WorldMap) {
    let mut terrains: Vec<&str> = map.rooms().map(|room| room.environment.as_str()).collect();
    terrains.sort_unstable();
    terrains.dedup();
    let size = Vec2::splat(ui.text_style_height(&egui::TextStyle::Body) * 0.8);
    let swatch = |ui: &mut egui::Ui, draw: &dyn Fn(&egui::Painter, Rect)| {
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        draw(ui.painter(), rect);
    };
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            for terrain in &terrains {
                let [r, g, b] = terrain_color(terrain);
                swatch(ui, &|painter, rect| {
                    painter.rect_filled(rect, 2.0, Color32::from_rgb(r, g, b));
                });
                ui.label(if terrain.is_empty() {
                    "(no terrain sent)"
                } else {
                    terrain
                });
                ui.add_space(6.0);
            }
        });
        ui.horizontal_wrapped(|ui| {
            swatch(ui, &|painter, rect| {
                painter.rect_stroke(
                    rect.shrink(2.0),
                    2.0,
                    Stroke::new(2.0_f32, CURRENT),
                    StrokeKind::Outside,
                );
            });
            ui.label("you");
            ui.add_space(6.0);
            swatch(ui, &|painter, rect| {
                let tip = rect.center_top();
                painter.add(Shape::convex_polygon(
                    vec![tip, rect.left_bottom(), rect.right_bottom()],
                    Color32::WHITE,
                    Stroke::NONE,
                ));
            });
            ui.label("up/down exit");
            ui.add_space(6.0);
            swatch(ui, &|painter, rect| {
                painter.circle_filled(rect.center(), rect.width() * 0.25, Color32::WHITE);
            });
            ui.label("other exit (in, portal)");
            ui.add_space(6.0);
            swatch(ui, &|painter, rect| {
                painter.circle_filled(rect.center(), rect.width() * 0.3, NOTE);
            });
            ui.label("note");
            ui.add_space(6.0);
            swatch(ui, &|painter, rect| {
                painter.line_segment(
                    [rect.left_center(), rect.right_center()],
                    Stroke::new(1.5_f32, EXIT),
                );
            });
            ui.label("exit");
            ui.add_space(6.0);
            swatch(ui, &|painter, rect| {
                painter.line_segment(
                    [rect.left_center(), rect.center()],
                    Stroke::new(1.0_f32, EXIT_UNKNOWN),
                );
            });
            ui.label("not visited yet, or a bent path");
        });
    });
}

fn room_details(ui: &mut egui::Ui, room: &Room) {
    ui.label(egui::RichText::new(&room.name).strong());
    let mut facts = vec![format!("Room {}", room.id)];
    if !room.area.is_empty() {
        facts.push(room.area.clone());
    }
    if !room.environment.is_empty() {
        facts.push(room.environment.clone());
    }
    ui.weak(facts.join(", "));
    if !room.exits.is_empty() {
        let exits: Vec<&str> = room.exits.keys().map(String::as_str).collect();
        ui.label(format!("Exits: {}", exits.join(", ")));
    }
    for (direction, commands) in &room.doors {
        ui.label(format!("Door {direction}: {}", commands.join(", ")));
    }
    if !room.note.is_empty() {
        ui.label(format!("Note: {}", room.note));
    }
}

/// What a click on `room` would do, for the tooltip.
fn walk_hint(map: &WorldMap, here: Option<RoomId>, room: RoomId) -> Option<String> {
    let here = here?;
    if here == room {
        return None;
    }
    Some(match map.path(here, room) {
        Some(steps) => format!("Click to walk here ({} steps)", steps.len()),
        None => "No known way here yet".to_string(),
    })
}

/// Fill color for a terrain name. Matches by contained words, so names
/// from other MUDs (`deep water`, `jungle`, `road`) get sensible colors.
pub fn terrain_color(environment: &str) -> [u8; 3] {
    let name = environment.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| name.contains(word));
    if has(&["underwater"]) {
        [25, 45, 120]
    } else if has(&["shallow"]) {
        [90, 160, 220]
    } else if has(&["water", "river", "lake", "ocean", "sea"]) {
        [50, 110, 200]
    } else if has(&["forest", "wood", "jungle"]) {
        [40, 130, 50]
    } else if has(&["swamp", "marsh"]) {
        [85, 105, 60]
    } else if has(&["field", "plain", "grass"]) {
        [110, 170, 70]
    } else if has(&["hill"]) {
        [150, 110, 60]
    } else if has(&["mountain"]) {
        [165, 165, 165]
    } else if has(&["desert", "sand", "beach"]) {
        [210, 185, 90]
    } else if has(&["air", "sky"]) {
        [120, 200, 220]
    } else if has(&["lava", "fire"]) {
        [200, 60, 30]
    } else if has(&["tundra", "ice", "snow", "cold"]) {
        [225, 235, 240]
    } else if has(&["node"]) {
        [190, 70, 190]
    } else if has(&["city", "road", "street", "town"]) {
        [115, 115, 125]
    } else if has(&["indoor", "inside", "building"]) {
        [150, 130, 110]
    } else {
        [90, 90, 95]
    }
}

#[cfg(test)]
mod tests {
    use super::terrain_color;

    #[test]
    fn known_terrains_have_their_own_colors() {
        // Every known terrain name, except "unknown", gets a distinct color.
        let names = [
            "indoors",
            "city",
            "field",
            "forest",
            "hills",
            "mountain",
            "shallowwater",
            "water",
            "air",
            "desert",
            "underwater",
            "lava",
            "tundra",
            "node",
        ];
        let mut colors: Vec<[u8; 3]> = names.iter().map(|n| terrain_color(n)).collect();
        let fallback = terrain_color("unknown");
        assert!(!colors.contains(&fallback));
        colors.sort();
        colors.dedup();
        assert_eq!(colors.len(), names.len());
    }

    #[test]
    fn other_muds_names_match_by_word() {
        assert_eq!(terrain_color("Deep Water"), terrain_color("water"));
        assert_eq!(terrain_color("jungle"), terrain_color("forest"));
        assert_eq!(terrain_color("road"), terrain_color("city"));
        assert_eq!(terrain_color("shallowwater"), terrain_color("shallow"));
        assert_ne!(terrain_color("underwater"), terrain_color("water"));
    }
}
