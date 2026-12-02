//! Side panel showing structured data from GMCP, MSDP and MSSP: gauges for
//! anything that looks like current/maximum stats, then a browsable tree.

use std::collections::BTreeMap;

use eframe::egui;
use serde_json::{Map, Value};

/// Most entries shown per object/array, to keep huge payloads usable.
const MAX_CHILDREN: usize = 200;

/// Latest value of every GMCP package / MSDP variable / MSSP table.
#[derive(Debug, Default)]
pub struct MudData {
    /// Keys look like `GMCP Char.Vitals`, `MSDP HEALTH`, `MSSP`.
    entries: BTreeMap<String, Value>,
}

impl MudData {
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn set_gmcp(&mut self, package: &str, data: Value) {
        self.entries.insert(format!("GMCP {package}"), data);
    }

    pub fn set_msdp(&mut self, variables: Map<String, Value>) {
        for (name, value) in variables {
            self.entries.insert(format!("MSDP {name}"), value);
        }
    }

    pub fn set_mssp(&mut self, variables: Map<String, Value>) {
        self.entries.insert("MSSP".into(), Value::Object(variables));
    }

    /// (label, current, maximum) for stats that have a matching maximum,
    /// e.g. `hp`/`maxhp` (IRE, Aardwolf) or `HEALTH`/`HEALTH_MAX` (MSDP).
    pub fn gauges(&self) -> Vec<(String, f64, f64)> {
        let mut values: BTreeMap<String, f64> = BTreeMap::new();
        for (key, value) in &self.entries {
            let lower = key.to_ascii_lowercase();
            if let Some(name) = lower.strip_prefix("msdp ") {
                if let Some(number) = as_number(value) {
                    values.insert(name.to_string(), number);
                }
            } else if lower.starts_with("gmcp char.")
                && let Value::Object(fields) = value
            {
                for (field, value) in fields {
                    if let Some(number) = as_number(value) {
                        values.insert(field.to_ascii_lowercase(), number);
                    }
                }
            }
        }
        let mut gauges = Vec::new();
        for (name, &current) in &values {
            if name.starts_with("max") {
                continue;
            }
            let max = [
                format!("max{name}"),
                format!("max_{name}"),
                format!("{name}_max"),
                format!("{name}max"),
            ]
            .iter()
            .find_map(|candidate| values.get(candidate).copied());
            if let Some(max) = max.filter(|max| *max > 0.0) {
                gauges.push((name.to_ascii_uppercase(), current, max));
            }
        }
        // Health and mana first, as players expect; anything else after,
        // alphabetically (the sort is stable and `values` is sorted).
        gauges.sort_by_key(|(name, _, _)| gauge_rank(name));
        gauges
    }

    /// `colors` holds the user's bar colors (edited from each bar's menu);
    /// `horizontal` lays the bars out side by side for a top/bottom panel.
    pub fn show(
        &self,
        ui: &mut egui::Ui,
        colors: &mut BTreeMap<String, [u8; 3]>,
        horizontal: bool,
    ) {
        let gauges = self.gauges();
        if !gauges.is_empty() {
            if horizontal {
                ui.horizontal_wrapped(|ui| {
                    for (label, current, max) in &gauges {
                        gauge_bar(
                            ui,
                            label,
                            *current,
                            *max,
                            colors,
                            Some(HORIZONTAL_BAR_WIDTH),
                        );
                    }
                });
            } else {
                for (label, current, max) in &gauges {
                    gauge_bar(ui, label, *current, *max, colors, None);
                }
            }
            ui.separator();
        }
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for (key, value) in &self.entries {
                    show_value(ui, key, value, key);
                }
            });
    }
}

/// Display order for well-known stats: health, mana, endurance/moves,
/// willpower; unknown names come last.
fn gauge_rank(name: &str) -> u8 {
    match name.to_ascii_lowercase().as_str() {
        "hp" | "health" => 0,
        "mp" | "mana" | "sp" => 1,
        "ep" | "endurance" | "moves" | "mv" | "movement" | "stamina" => 2,
        "wp" | "willpower" => 3,
        _ => 4,
    }
}

/// Bar color: health red, mana purple; `None` keeps the theme's blue.
fn gauge_color(name: &str) -> Option<egui::Color32> {
    match gauge_rank(name) {
        0 => Some(egui::Color32::from_rgb(180, 40, 40)),
        1 => Some(egui::Color32::from_rgb(120, 60, 170)),
        _ => None,
    }
}

/// Width of each bar when they sit side by side in a top/bottom panel.
const HORIZONTAL_BAR_WIDTH: f32 = 220.0;

/// Quick picks in a bar's color menu. Mid-tone on purpose, so the bar's
/// light label text stays readable on every one of them.
const SWATCHES: [(&str, [u8; 3]); 12] = [
    ("Red", [180, 40, 40]),
    ("Crimson", [140, 20, 50]),
    ("Orange", [200, 100, 20]),
    ("Gold", [160, 125, 20]),
    ("Green", [40, 140, 60]),
    ("Olive", [100, 120, 40]),
    ("Teal", [20, 130, 130]),
    ("Blue", [40, 90, 180]),
    ("Purple", [120, 60, 170]),
    ("Magenta", [170, 50, 130]),
    ("Brown", [120, 80, 40]),
    ("Grey", [100, 100, 100]),
];

/// The user's color for a bar if set, else the built-in default
/// (`None` means the theme's selection blue).
fn resolve_color(label: &str, colors: &BTreeMap<String, [u8; 3]>) -> Option<egui::Color32> {
    colors
        .get(label)
        .map(|[r, g, b]| egui::Color32::from_rgb(*r, *g, *b))
        .or_else(|| gauge_color(label))
}

/// One gauge. Left- or right-clicking it opens a color menu: swatches,
/// a full picker, and a reset back to the default.
fn gauge_bar(
    ui: &mut egui::Ui,
    label: &str,
    current: f64,
    max: f64,
    colors: &mut BTreeMap<String, [u8; 3]>,
    width: Option<f32>,
) {
    let fraction = (current / max).clamp(0.0, 1.0) as f32;
    let fill = resolve_color(label, colors).unwrap_or(ui.visuals().selection.bg_fill);
    let mut bar = egui::ProgressBar::new(fraction).fill(fill).text(format!(
        "{label}  {} / {}",
        fmt_number(current),
        fmt_number(max)
    ));
    if let Some(width) = width {
        bar = bar.desired_width(width);
    }
    let rect = ui.add(bar).rect;
    let response = ui
        .interact(rect, ui.id().with(("gauge", label)), egui::Sense::click())
        .on_hover_text("Click to change this bar's color");
    let toggle = response.clicked() || response.secondary_clicked();
    egui::Popup::from_response(&response)
        .open_memory(toggle.then_some(egui::SetOpenCommand::Toggle))
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| color_menu(ui, label, fill, colors));
}

fn color_menu(
    ui: &mut egui::Ui,
    label: &str,
    current: egui::Color32,
    colors: &mut BTreeMap<String, [u8; 3]>,
) {
    ui.strong(format!("{label} color"));
    egui::Grid::new(("swatches", label))
        .spacing([4.0, 4.0])
        .show(ui, |ui| {
            for (index, (name, rgb)) in SWATCHES.iter().enumerate() {
                let color = egui::Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
                let (rect, response) =
                    ui.allocate_exact_size(egui::vec2(22.0, 22.0), egui::Sense::click());
                let stroke = if color == current {
                    egui::Stroke::new(2.0_f32, ui.visuals().strong_text_color())
                } else if response.hovered() {
                    egui::Stroke::new(1.0_f32, ui.visuals().text_color())
                } else {
                    egui::Stroke::NONE
                };
                ui.painter().rect_filled(rect, 3.0, color);
                ui.painter()
                    .rect_stroke(rect, 3.0, stroke, egui::StrokeKind::Inside);
                if response.on_hover_text(*name).clicked() {
                    colors.insert(label.to_string(), *rgb);
                }
                if index % 6 == 5 {
                    ui.end_row();
                }
            }
        });
    ui.separator();
    ui.label("Custom");
    let mut picked = current;
    if egui::color_picker::color_picker_color32(ui, &mut picked, egui::color_picker::Alpha::Opaque)
    {
        colors.insert(label.to_string(), [picked.r(), picked.g(), picked.b()]);
    }
    ui.separator();
    ui.horizontal(|ui| {
        if ui
            .add_enabled(
                colors.contains_key(label),
                egui::Button::new("Reset to default"),
            )
            .clicked()
        {
            colors.remove(label);
        }
        if ui.button("Close").clicked() {
            egui::Popup::close_all(ui.ctx());
        }
    });
}

fn as_number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn fmt_number(value: f64) -> String {
    if value.fract() == 0.0 {
        format!("{value:.0}")
    } else {
        format!("{value:.1}")
    }
}

fn show_value(ui: &mut egui::Ui, label: &str, value: &Value, id: &str) {
    match value {
        Value::Object(fields) => {
            egui::CollapsingHeader::new(label)
                .id_salt(id)
                .show(ui, |ui| {
                    for (name, child) in fields.iter().take(MAX_CHILDREN) {
                        show_value(ui, name, child, &format!("{id}/{name}"));
                    }
                    if fields.len() > MAX_CHILDREN {
                        ui.weak(format!("… {} more", fields.len() - MAX_CHILDREN));
                    }
                });
        }
        Value::Array(items) => {
            egui::CollapsingHeader::new(format!("{label} [{}]", items.len()))
                .id_salt(id)
                .show(ui, |ui| {
                    for (index, child) in items.iter().take(MAX_CHILDREN).enumerate() {
                        show_value(ui, &index.to_string(), child, &format!("{id}/{index}"));
                    }
                });
        }
        scalar => {
            let text = match scalar {
                Value::String(s) => s.clone(),
                Value::Null => "—".into(),
                other => other.to_string(),
            };
            ui.horizontal_wrapped(|ui| {
                ui.strong(label);
                ui.label(text);
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn obj(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn gauges_from_ire_style_gmcp() {
        let mut data = MudData::default();
        data.set_gmcp(
            "Char.Vitals",
            json!({"hp": "450", "maxhp": "500", "mp": "10", "maxmp": "20", "nl": "35"}),
        );
        assert_eq!(
            data.gauges(),
            vec![("HP".into(), 450.0, 500.0), ("MP".into(), 10.0, 20.0)]
        );
    }

    #[test]
    fn gauges_across_aardwolf_style_packages() {
        let mut data = MudData::default();
        data.set_gmcp("char.vitals", json!({"hp": 90, "mana": 50, "moves": 300}));
        data.set_gmcp(
            "char.maxstats",
            json!({"maxhp": 100, "maxmana": 80, "maxmoves": 310}),
        );
        let names: Vec<String> = data.gauges().into_iter().map(|g| g.0).collect();
        assert_eq!(names, ["HP", "MANA", "MOVES"]);
    }

    #[test]
    fn gauges_put_health_and_mana_first() {
        let mut data = MudData::default();
        data.set_gmcp(
            "Char.Vitals",
            json!({"ep": "600", "maxep": "600", "hp": "350", "maxhp": "350",
                   "mp": "385", "maxmp": "385", "wp": "600", "maxwp": "600",
                   "xp": "5", "maxxp": "10"}),
        );
        let names: Vec<String> = data.gauges().into_iter().map(|g| g.0).collect();
        assert_eq!(names, ["HP", "MP", "EP", "WP", "XP"]);
    }

    #[test]
    fn gauge_colors() {
        assert_eq!(
            gauge_color("HP"),
            Some(egui::Color32::from_rgb(180, 40, 40))
        );
        assert_eq!(gauge_color("HEALTH"), gauge_color("HP"));
        assert_eq!(
            gauge_color("MANA"),
            Some(egui::Color32::from_rgb(120, 60, 170))
        );
        assert_eq!(gauge_color("MP"), gauge_color("MANA"));
        assert_eq!(gauge_color("EP"), None);
        assert_eq!(gauge_color("MOVES"), None);
    }

    #[test]
    fn gauges_from_msdp() {
        let mut data = MudData::default();
        data.set_msdp(obj(
            json!({"HEALTH": "5", "HEALTH_MAX": "10", "LEVEL": "3"}),
        ));
        assert_eq!(data.gauges(), vec![("HEALTH".into(), 5.0, 10.0)]);
    }

    #[test]
    fn user_colors_override_defaults() {
        let mut colors = BTreeMap::new();
        assert_eq!(resolve_color("HP", &colors), gauge_color("HP"));
        assert_eq!(resolve_color("BLOODPOOL", &colors), None);
        colors.insert("HP".to_string(), [10, 20, 30]);
        colors.insert("BLOODPOOL".to_string(), [150, 20, 30]);
        assert_eq!(
            resolve_color("HP", &colors),
            Some(egui::Color32::from_rgb(10, 20, 30))
        );
        assert_eq!(
            resolve_color("BLOODPOOL", &colors),
            Some(egui::Color32::from_rgb(150, 20, 30))
        );
        // Other bars keep their defaults.
        assert_eq!(resolve_color("MANA", &colors), gauge_color("MANA"));
    }
}
