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

    pub fn show(&self, ui: &mut egui::Ui) {
        let gauges = self.gauges();
        if !gauges.is_empty() {
            for (label, current, max) in gauges {
                let fraction = (current / max).clamp(0.0, 1.0) as f32;
                let mut bar = egui::ProgressBar::new(fraction).text(format!(
                    "{label}  {} / {}",
                    fmt_number(current),
                    fmt_number(max)
                ));
                if let Some(color) = gauge_color(&label) {
                    bar = bar.fill(color);
                }
                ui.add(bar);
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
}
