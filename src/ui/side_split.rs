//! Sizes of the sections in a side panel (status, map, capture panels):
//! heights when stacked on a left/right panel, widths side by side on a
//! top/bottom one, and the dividers dragged between them to change them.
//!
//! While a divider is being dragged the new shares live in egui's memory,
//! and reach the settings only when it is let go: the layout is part of
//! the profile, and a profile change rebuilds every session's aliases and
//! triggers, which is too much to do on every frame of a drag.

use std::collections::BTreeMap;

use eframe::egui;

/// The smallest a section can be dragged to, so it stays grabbable.
pub const MIN_HEIGHT: f32 = 40.0;

/// Thickness of a divider's drawn line area (the same as `ui.separator()`).
const DIVIDER_HEIGHT: f32 = 6.0;

/// Heights for `names`, filling `room` exactly. A section the user dragged
/// gets its saved share of `room`; the others get their `defaults`. When the
/// two don't add up (a tab was switched on or off, the panel was resized),
/// everything is scaled to fit.
pub fn heights(
    names: &[String],
    defaults: &[f32],
    shares: &BTreeMap<String, f32>,
    room: f32,
) -> Vec<f32> {
    let mut heights: Vec<f32> = names
        .iter()
        .zip(defaults)
        .map(|(name, default)| match shares.get(name) {
            Some(share) if share.is_finite() => (share * room).max(0.0),
            _ => default.max(0.0),
        })
        .collect();
    let sum: f32 = heights.iter().sum();
    if sum > 0.0 {
        for height in &mut heights {
            *height *= room / sum;
        }
    } else if !heights.is_empty() {
        let each = room / heights.len() as f32;
        heights.iter_mut().for_each(|height| *height = each);
    }
    heights
}

/// Moves the divider below section `above` by `delta`, growing one
/// neighbour and shrinking the other; neither goes under [`MIN_HEIGHT`]
/// (or under what it already is, if it is smaller than that).
pub fn drag(heights: &mut [f32], above: usize, delta: f32) {
    let Some(&below) = heights.get(above + 1) else {
        return;
    };
    let lowest = -(heights[above] - MIN_HEIGHT).max(0.0);
    let highest = (below - MIN_HEIGHT).max(0.0);
    let delta = delta.clamp(lowest, highest);
    heights[above] += delta;
    heights[above + 1] -= delta;
}

/// Saves `heights` as shares of `room` for each of `names`.
pub fn remember(names: &[String], heights: &[f32], room: f32, shares: &mut BTreeMap<String, f32>) {
    if room <= 0.0 {
        return;
    }
    for (name, height) in names.iter().zip(heights) {
        shares.insert(name.clone(), height / room);
    }
}

/// What happened to a divider this frame.
pub enum Divider {
    Idle,
    /// Dragged up (negative) or down by this many points.
    Dragged(f32),
    /// Double-clicked: back to the automatic heights.
    Reset,
}

/// A line between two sections that can be dragged: up and down between
/// `stacked` sections (a full-width line), else left and right (a
/// full-height one). It takes the same room as `ui.separator()`, but the
/// gaps around it can be grabbed too, so it is not a 1 px target.
pub fn divider(ui: &mut egui::Ui, index: usize, stacked: bool) -> Divider {
    let gap = ui.spacing().item_spacing;
    let (size, grow, cursor) = if stacked {
        (
            egui::vec2(ui.available_width(), DIVIDER_HEIGHT),
            egui::vec2(0.0, gap.y),
            egui::CursorIcon::ResizeVertical,
        )
    } else {
        (
            egui::vec2(DIVIDER_HEIGHT, ui.available_height()),
            egui::vec2(gap.x, 0.0),
            egui::CursorIcon::ResizeHorizontal,
        )
    };
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let response = ui
        .interact(
            rect.expand2(grow),
            ui.id().with(("side_divider", index)),
            egui::Sense::click_and_drag(),
        )
        .on_hover_cursor(cursor)
        .on_hover_text("Drag to resize. Double-click to reset.");
    if response.dragged() {
        ui.ctx().set_cursor_icon(cursor);
    }
    let visuals = ui.visuals();
    let stroke = if response.hovered() || response.dragged() {
        visuals.widgets.hovered.fg_stroke
    } else {
        visuals.widgets.noninteractive.bg_stroke
    };
    if stacked {
        ui.painter().hline(rect.x_range(), rect.center().y, stroke);
    } else {
        ui.painter().vline(rect.center().x, rect.y_range(), stroke);
    }
    if response.double_clicked() {
        Divider::Reset
    } else if response.dragged() {
        let delta = response.drag_delta();
        Divider::Dragged(if stacked { delta.y } else { delta.x })
    } else {
        Divider::Idle
    }
}

/// Where a drag's shares are kept until it is let go.
fn live_id(key: &str) -> egui::Id {
    egui::Id::new(("side_split_live", key))
}

/// The shares to lay out with: those of a drag going on under `key`, else
/// the `saved` ones.
pub fn shares(ui: &egui::Ui, key: &str, saved: &BTreeMap<String, f32>) -> BTreeMap<String, f32> {
    ui.data(|d| d.get_temp(live_id(key)))
        .unwrap_or_else(|| saved.clone())
}

/// What the dividers did this frame, for [`settle`].
#[derive(Default, PartialEq)]
pub enum Change {
    #[default]
    None,
    Moved,
    Reset,
}

/// Applies this frame's divider `change` to `sizes` of `names` in `room`:
/// while dragging, the shares are kept in egui memory under `key`; once
/// the mouse button is up they go into `saved`. A reset forgets the
/// sections' saved shares.
pub fn settle(
    ui: &egui::Ui,
    key: &str,
    change: Change,
    names: &[String],
    sizes: &[f32],
    room: f32,
    saved: &mut BTreeMap<String, f32>,
) {
    let id = live_id(key);
    match change {
        Change::Reset => {
            ui.data_mut(|d| d.remove::<BTreeMap<String, f32>>(id));
            for name in names {
                saved.remove(name);
            }
            ui.ctx().request_repaint();
        }
        Change::Moved => {
            let mut live = shares(ui, key, saved);
            remember(names, sizes, room, &mut live);
            ui.data_mut(|d| d.insert_temp(id, live));
            ui.ctx().request_repaint();
        }
        // Let go (or the section dragged went away mid-drag): save.
        Change::None => {
            if !ui.ctx().input(|i| i.pointer.any_down())
                && let Some(live) = ui.data_mut(|d| d.remove_temp::<BTreeMap<String, f32>>(id))
            {
                *saved = live;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|name| name.to_string()).collect()
    }

    fn assert_near(got: &[f32], want: &[f32]) {
        assert_eq!(got.len(), want.len(), "{got:?} vs {want:?}");
        for (g, w) in got.iter().zip(want) {
            assert!((g - w).abs() < 0.01, "{got:?} vs {want:?}");
        }
    }

    #[test]
    fn defaults_used_until_dragged() {
        let got = heights(
            &names(&["Status", "Map"]),
            &[100.0, 300.0],
            &BTreeMap::new(),
            400.0,
        );
        assert_near(&got, &[100.0, 300.0]);
    }

    #[test]
    fn saved_shares_follow_the_panel_height() {
        let shares = BTreeMap::from([("Map".to_string(), 0.25), ("Chat".to_string(), 0.75)]);
        let got = heights(&names(&["Map", "Chat"]), &[400.0, 400.0], &shares, 800.0);
        assert_near(&got, &[200.0, 600.0]);
    }

    #[test]
    fn switching_a_tab_off_rescales_the_rest() {
        let shares = BTreeMap::from([
            ("Status".to_string(), 0.2),
            ("Map".to_string(), 0.2),
            ("Chat".to_string(), 0.6),
        ]);
        let got = heights(&names(&["Status", "Chat"]), &[0.0, 0.0], &shares, 400.0);
        assert_near(&got, &[100.0, 300.0]);
    }

    #[test]
    fn heights_always_fill_the_room() {
        let shares = BTreeMap::from([("Map".to_string(), 0.9)]);
        let got = heights(
            &names(&["Status", "Map", "Chat"]),
            &[120.0, 140.0, 140.0],
            &shares,
            400.0,
        );
        assert!((got.iter().sum::<f32>() - 400.0).abs() < 0.01);
        assert!(got[1] > got[2]);
    }

    #[test]
    fn drag_moves_room_between_neighbours() {
        let mut got = vec![100.0, 200.0, 100.0];
        drag(&mut got, 0, 50.0);
        assert_near(&got, &[150.0, 150.0, 100.0]);
    }

    #[test]
    fn drag_stops_at_the_minimum() {
        let mut got = vec![100.0, 100.0];
        drag(&mut got, 0, 500.0);
        assert_near(&got, &[200.0 - MIN_HEIGHT, MIN_HEIGHT]);
        drag(&mut got, 0, -500.0);
        assert_near(&got, &[MIN_HEIGHT, 200.0 - MIN_HEIGHT]);
    }

    #[test]
    fn remembered_shares_round_trip() {
        let list = names(&["Status", "Map"]);
        let mut shares = BTreeMap::new();
        remember(&list, &[150.0, 250.0], 400.0, &mut shares);
        assert_near(
            &heights(&list, &[1.0, 1.0], &shares, 400.0),
            &[150.0, 250.0],
        );
    }
}
