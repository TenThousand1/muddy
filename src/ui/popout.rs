//! Capture panels and the map in their own OS windows ("pop out"), so
//! channel chat or the map can sit on a second monitor and nothing is
//! missed during combat spam.
//!
//! Each popped-out panel is an egui viewport. The window shows the active
//! session's panel of that name, remembers its place and size in settings,
//! can stay on top, and counts unread lines in its title while unfocused.

use std::collections::{BTreeMap, HashMap, HashSet};

use eframe::egui;

use muddy::config::{POPOUT_MIN_SIZE, PopoutWindow};
use muddy::terminal::Terminal;

use super::side_tabs::MAP;
use super::terminal_view::{Highlights, LinkAction, TerminalView};

#[derive(Default)]
pub struct Popouts {
    /// One view per window, so a right-click menu opens in its own window.
    views: HashMap<String, TerminalView>,
    /// Windows already opened: their saved place is applied only once, so
    /// it never fights the user dragging them.
    created: HashSet<String>,
    /// Line number up to which each window has been seen (focused).
    seen: HashMap<String, u64>,
}

/// The number the next line appended to `panel` will get.
fn next_line(panel: &Terminal) -> u64 {
    panel.first_line_number() + panel.lines().len() as u64
}

/// "Chat", "Chat (3 new)".
fn title(name: &str, unread: u64) -> String {
    if unread == 0 {
        format!("{name} - Muddy")
    } else {
        format!("{name} ({unread} new) - Muddy")
    }
}

impl Popouts {
    /// Draws every popped-out window. `windows` is the saved list (edited
    /// here: place, size, always-on-top, and closing when docked back);
    /// `panels` are the active session's capture panels. The window named
    /// [`MAP`] is drawn by `map` instead of from a panel.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        windows: &mut BTreeMap<String, PopoutWindow>,
        panels: &BTreeMap<String, Terminal>,
        template: &TerminalView,
        map: &mut dyn FnMut(&mut egui::Ui),
    ) -> Option<LinkAction> {
        let mut action = None;
        // Forget per-window state for docked windows, so reopening one
        // applies its saved place again.
        let open = |name: &String| windows.get(name).is_some_and(|w| w.open);
        self.created.retain(|name| open(name));
        self.views.retain(|name, _| open(name));
        self.seen.retain(|name, _| open(name));
        for (name, window) in windows.iter_mut().filter(|(_, w)| w.open) {
            let panel = panels.get(name);
            let next = panel.map_or(0, next_line);
            let seen = self.seen.entry(name.clone()).or_insert(next);
            // A new session's panel restarts numbering; don't go negative.
            *seen = (*seen).min(next);
            let unread = next - *seen;

            let level = if window.always_on_top {
                egui::WindowLevel::AlwaysOnTop
            } else {
                egui::WindowLevel::Normal
            };
            let mut builder = egui::ViewportBuilder::default()
                .with_title(title(name, unread))
                .with_window_level(level)
                .with_min_inner_size(POPOUT_MIN_SIZE);
            if self.created.insert(name.clone()) {
                let (position, size) = window.safe_place();
                builder = builder.with_inner_size(size);
                if let Some(position) = position {
                    builder = builder.with_position(position);
                }
            }

            let view = self.views.entry(name.clone()).or_default();
            view.palette = template.palette.clone();
            view.font_size = template.font_size;

            let mut dock = false;
            let mut on_top = window.always_on_top;
            let mut focused = false;
            let mut place = None;
            let id = egui::ViewportId::from_hash_of(("capture_window", name));
            ctx.show_viewport_immediate(id, builder, |ctx, _class| {
                let (close, has_focus, minimized, outer, inner) = ctx.input(|i| {
                    let info = i.viewport();
                    (
                        info.close_requested(),
                        info.focused.unwrap_or(false),
                        info.minimized.unwrap_or(false),
                        info.outer_rect,
                        info.inner_rect,
                    )
                });
                focused = has_focus;
                dock |= close;
                // Windows parks minimized windows near -32000: never save that.
                if !minimized
                    && let (Some(outer), Some(inner)) = (outer, inner)
                    && outer.min.x.is_finite()
                    && outer.min.y.is_finite()
                    && inner.size().x.is_finite()
                    && inner.size().y.is_finite()
                {
                    place = Some((outer.min, inner.size()));
                }
                egui::TopBottomPanel::top("popout_bar").show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut on_top, "Always on top");
                        if ui
                            .button("Dock back")
                            .on_hover_text("Put this panel back in the side panel")
                            .clicked()
                        {
                            dock = true;
                        }
                    });
                });
                if name == MAP {
                    egui::CentralPanel::default().show(ctx, |ui| map(ui));
                    return;
                }
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(
                    ctx,
                    |ui| match panel {
                        Some(panel) => {
                            let output = view.show(ui, panel, &Highlights::default());
                            if output.action.is_some() {
                                action = output.action;
                            }
                        }
                        None => {
                            ui.add_space(8.0);
                            ui.weak(format!(
                                "  Nothing in {name} yet for this session. Lines \
                                 appear here as triggers capture them."
                            ));
                        }
                    },
                );
            });

            if focused {
                *seen = next;
            }
            window.always_on_top = on_top;
            if let Some((position, size)) = place {
                // Only store real moves, so settings don't resave every frame.
                let moved = window
                    .position
                    .is_none_or(|[x, y]| (x - position.x).abs() + (y - position.y).abs() > 1.0);
                if moved {
                    window.position = Some([position.x, position.y]);
                }
                let [w, h] = window.size;
                if (w - size.x).abs() + (h - size.y).abs() > 1.0 {
                    window.size = [size.x, size.y];
                }
            }
            if dock {
                // Keep the place and size for next time.
                window.open = false;
            }
        }
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_count_unread_lines() {
        assert_eq!(title("Chat", 0), "Chat - Muddy");
        assert_eq!(title("Chat", 3), "Chat (3 new) - Muddy");
    }

    #[test]
    fn next_line_counts_appended_lines() {
        let mut panel = Terminal::new(100);
        let before = next_line(&panel);
        panel.feed(b"one\r\ntwo\r\n");
        assert_eq!(next_line(&panel) - before, 2);
    }
}
