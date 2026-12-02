//! Renders a [`Terminal`] in egui.
//!
//! Lines are wrapped like a terminal: hard breaks every `columns`
//! characters, so every visual row has the same height. That lets the view
//! compute the scroll height arithmetically and lay out only the rows on
//! screen, even with a 10 000-line scrollback.
//!
//! MXP links are underlined; left click runs the default command, right click
//! lists all of a link's commands.

use std::sync::Arc;

use eframe::egui::{self, Color32, FontId, Stroke, TextFormat, text::LayoutJob};
use muddy::terminal::{Color, Line, Link, Palette, Rgb, SearchMatch, Span, Terminal};

/// Search results to highlight, and an optional line to scroll to.
#[derive(Default)]
pub struct Highlights<'a> {
    /// Sorted by line.
    pub matches: &'a [SearchMatch],
    pub current: Option<usize>,
    pub scroll_to: Option<u64>,
}

const MATCH_BG: Color = Color::Rgb(110, 95, 20);
const CURRENT_MATCH_BG: Color = Color::Rgb(230, 140, 20);

/// What the user asked for by clicking a link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkAction {
    /// Send this command.
    Send(String),
    /// Put this command in the input box.
    Prompt(String),
    /// Open this web address.
    OpenUrl(String),
    /// Put this text on the clipboard.
    Copy(String),
    /// Open the Find bar searching for this text.
    Find(String),
    /// Offer to capture lines like this one (a channel line) to a panel.
    CaptureLike(String),
}

/// Result of drawing the terminal for one frame.
pub struct ViewOutput {
    /// Size in character cells (columns, rows), for NAWS.
    pub size: (u16, u16),
    pub action: Option<LinkAction>,
}

/// A right-click menu listing a link's commands.
struct LinkMenu {
    position: egui::Pos2,
    /// (label, action) pairs.
    items: Vec<(String, LinkAction)>,
}

pub struct TerminalView {
    pub palette: Palette,
    pub font_size: f32,
    menu: Option<LinkMenu>,
    /// The view is at the bottom and should stay there as text arrives.
    following: bool,
    /// The height a drawn row really takes, measured; `None` until a row
    /// has been drawn (the font's row height is used until then).
    row_px: Option<f32>,
}

impl Default for TerminalView {
    fn default() -> Self {
        Self {
            palette: Palette::default(),
            font_size: 14.0,
            menu: None,
            following: true,
            row_px: None,
        }
    }
}

/// Character ranges of links within one visual row.
type RowLinks = Vec<(usize, usize, Arc<Link>)>;

impl TerminalView {
    fn font(&self) -> FontId {
        FontId::monospace(self.font_size)
    }

    /// Draws the terminal.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        terminal: &Terminal,
        highlights: &Highlights<'_>,
    ) -> ViewOutput {
        let font = self.font();
        let (char_width, row_height) = ui.fonts_mut(|fonts| {
            (
                fonts.glyph_width(&font, 'M').max(1.0),
                fonts.row_height(&font).max(1.0),
            )
        });

        let mut size = (80, 24);
        let mut action = None;
        let mut new_menu = None;
        let menu_open = self.menu.is_some();
        egui::Frame::new()
            .fill(rgb(self.palette.background))
            .inner_margin(egui::Margin::same(4))
            .show(ui, |ui| {
                let scrollbar = ui.spacing().scroll.allocated_width();
                let available = ui.available_size();
                let columns = cells(available.x - scrollbar, char_width);
                size = (columns as u16, cells(available.y, row_height) as u16);

                let lines = terminal.lines();
                let current = terminal.current_line();
                let rows_of = |line: &Line| {
                    if line.hidden {
                        0
                    } else {
                        line.len().div_ceil(columns).max(1)
                    }
                };
                let first_number = terminal.first_line_number();
                let mut total_rows: usize = lines.iter().map(rows_of).sum();
                if !current.is_empty() {
                    total_rows += rows_of(current);
                }

                // Following the bottom is done here rather than with egui's
                // stick_to_bottom: that moves to the new bottom only after
                // the rows were drawn, so every new line (each Enter) showed
                // one frame at the old position and the text hopped. The
                // row count is known before drawing, so the bottom is too.
                // Rows are laid out with the height a drawn row really takes
                // (measured last frame): a label is a fraction of a pixel
                // taller than the font's row height, which over a screen of
                // rows put the computed bottom a row short.
                let row_height = self.row_px.unwrap_or(row_height);
                let bottom = (total_rows as f32 * row_height - available.y).max(0.0);
                let mut scroll = egui::ScrollArea::vertical().auto_shrink([false, false]);
                let forced = highlights.scroll_to.is_none() && self.following;
                if forced {
                    scroll = scroll.vertical_scroll_offset(bottom);
                }
                let mut measured: Option<f32> = None;
                if let Some(target) = highlights.scroll_to {
                    let before: usize = lines
                        .iter()
                        .take(target.saturating_sub(first_number) as usize)
                        .map(rows_of)
                        .sum();
                    let offset = before as f32 * row_height - available.y / 2.0;
                    scroll = scroll.vertical_scroll_offset(offset.max(0.0));
                }
                let shown = ui.scope(|ui| {
                    ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                    scroll.show_rows(ui, row_height, total_rows, |ui, visible| {
                        let all = lines.iter().chain((!current.is_empty()).then_some(current));
                        let mut row = 0;
                        for (index, line) in all.enumerate() {
                            let line_rows = rows_of(line);
                            if row + line_rows <= visible.start {
                                row += line_rows;
                                continue;
                            }
                            let marked =
                                mark_matches(line, first_number + index as u64, highlights);
                            let line = marked.as_ref().unwrap_or(line);
                            for part in 0..line_rows {
                                if row >= visible.end {
                                    return;
                                }
                                if row >= visible.start {
                                    let (job, links) = self.row_job(line, part * columns, columns);
                                    let galley = ui.fonts_mut(|f| f.layout_job(job));
                                    let response = ui.add(
                                        egui::Label::new(galley.clone())
                                            .wrap_mode(egui::TextWrapMode::Extend)
                                            .selectable(true),
                                    );
                                    if measured.is_none() {
                                        measured = Some(response.rect.height());
                                    }
                                    let mut menu = None;
                                    if !links.is_empty() {
                                        let (clicked, link_menu) = link_interaction(
                                            ui, &response, &galley, &links, line, menu_open,
                                        );
                                        if clicked.is_some() {
                                            action = clicked;
                                        }
                                        menu = link_menu;
                                    }
                                    // Not on a link: right-click offers the
                                    // word under the pointer.
                                    if menu.is_none() && response.secondary_clicked() {
                                        menu = word_menu(&response, &galley, line, part * columns);
                                    }
                                    if menu.is_some() {
                                        new_menu = menu;
                                    }
                                }
                                row += 1;
                            }
                        }
                    })
                });
                if let Some(height) = measured.filter(|h| *h > 0.5)
                    && (height - row_height).abs() > 0.01
                {
                    self.row_px = Some(height);
                    ui.ctx().request_repaint();
                }
                // Still following after any scrolling done this frame? Only
                // scrolling up from where we put it stops it (never a gap
                // in our own sums); scrolling back to the bottom resumes it.
                let output = shown.inner;
                let max = (output.content_size.y - output.inner_rect.height()).max(0.0);
                let offset = output.state.offset.y;
                let at_bottom = offset >= max - row_height * 0.5;
                let left_alone = forced && offset >= bottom.min(max) - 0.5;
                self.following = at_bottom || left_alone;
            });
        if new_menu.is_some() {
            self.menu = new_menu;
        }
        if let Some(chosen) = self.show_menu(ui.ctx()) {
            action = Some(chosen);
        }
        ViewOutput { size, action }
    }

    fn show_menu(&mut self, ctx: &egui::Context) -> Option<LinkAction> {
        let menu = self.menu.as_ref()?;
        let mut chosen = None;
        let area = egui::Area::new(egui::Id::new("mxp_link_menu"))
            .order(egui::Order::Foreground)
            .fixed_pos(menu.position)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    for (label, item) in &menu.items {
                        if ui.button(label).clicked() {
                            chosen = Some(item.clone());
                        }
                    }
                });
            });
        let pressed_elsewhere =
            ctx.input(|i| i.pointer.primary_pressed()) && !area.response.contains_pointer();
        if chosen.is_some() || pressed_elsewhere || ctx.input(|i| i.key_pressed(egui::Key::Escape))
        {
            self.menu = None;
        }
        chosen
    }

    /// Layout for `count` characters of `line` starting at character `start`,
    /// plus the character ranges of links in that row.
    fn row_job(&self, line: &Line, start: usize, count: usize) -> (LayoutJob, RowLinks) {
        let font = self.font();
        let mut job = LayoutJob::default();
        let mut links = RowLinks::new();
        let mut skip = start;
        let mut remaining = count;
        let mut position = 0;
        for span in &line.spans {
            if remaining == 0 {
                break;
            }
            let chars = span.text.chars().count();
            if skip >= chars {
                skip -= chars;
                continue;
            }
            let text: String = span.text.chars().skip(skip).take(remaining).collect();
            let taken = text.chars().count();
            remaining -= taken;
            skip = 0;
            if let Some(link) = &span.link {
                links.push((position, position + taken, link.clone()));
            }
            position += taken;
            job.append(&text, 0.0, self.format(span, &font));
        }
        if job.sections.is_empty() {
            // Blank line: a space keeps the row at full height.
            job.append(
                " ",
                0.0,
                TextFormat::simple(font, rgb(self.palette.foreground)),
            );
        }
        (job, links)
    }

    fn format(&self, span: &Span, font: &FontId) -> TextFormat {
        let colors = self.palette.resolve(&span.style);
        let fg = rgb(colors.fg);
        let mut format = TextFormat::simple(font.clone(), fg);
        format.italics = span.style.italic;
        if let Some(bg) = colors.bg {
            format.background = rgb(bg);
        }
        if span.style.underline || span.link.is_some() {
            format.underline = Stroke::new(1.0_f32, fg);
        }
        if span.style.strikethrough {
            format.strikethrough = Stroke::new(1.0_f32, fg);
        }
        format
    }
}

/// Hover cursor, tooltip and clicks on a row that contains links. Returns a
/// left-click action and/or a right-click menu.
fn link_interaction(
    ui: &egui::Ui,
    response: &egui::Response,
    galley: &Arc<egui::Galley>,
    links: &RowLinks,
    line: &Line,
    menu_open: bool,
) -> (Option<LinkAction>, Option<LinkMenu>) {
    let Some(pointer) = response.hover_pos() else {
        return (None, None);
    };
    let offset = pointer - response.rect.min;
    if offset.x > galley.size().x {
        return (None, None);
    }
    let index = galley.cursor_from_pos(offset).index;
    let Some((_, _, link)) = links
        .iter()
        .find(|(start, end, _)| index >= *start && index < *end)
    else {
        return (None, None);
    };
    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    if let Some(hint) = link.hint().filter(|_| !menu_open) {
        egui::Tooltip::always_open(
            ui.ctx().clone(),
            ui.layer_id(),
            response.id.with("link_hint"),
            egui::PopupAnchor::Pointer,
        )
        .show(|ui| ui.label(hint));
    }
    let items = link_actions(link, &line.link_text(link));
    if response.clicked() {
        return (items.into_iter().next().map(|(_, a)| a), None);
    }
    if response.secondary_clicked() && !items.is_empty() {
        let menu = LinkMenu {
            position: pointer,
            items,
        };
        return (None, Some(menu));
    }
    (None, None)
}

/// The right-click menu for the word under the pointer in one row.
/// `row_start` is the row's first character within `line` (rows wrap).
fn word_menu(
    response: &egui::Response,
    galley: &Arc<egui::Galley>,
    line: &Line,
    row_start: usize,
) -> Option<LinkMenu> {
    let pointer = response.interact_pointer_pos().or(response.hover_pos())?;
    let offset = pointer - response.rect.min;
    if offset.x > galley.size().x {
        return None;
    }
    let index = row_start + galley.cursor_from_pos(offset).index;
    let text = line.text();
    let word = word_at(&text, index)?;
    let mut items = word_actions(&word);
    items.push((
        "Capture lines like this...".into(),
        LinkAction::CaptureLike(text),
    ));
    Some(LinkMenu {
        position: pointer,
        items,
    })
}

/// What the word menu offers.
fn word_actions(word: &str) -> Vec<(String, LinkAction)> {
    vec![
        (
            format!("help {word}"),
            LinkAction::Prompt(format!("help {word}")),
        ),
        (
            format!("Send \"help {word}\" now"),
            LinkAction::Send(format!("help {word}")),
        ),
        (
            format!("Copy \"{word}\""),
            LinkAction::Copy(word.to_string()),
        ),
        (
            format!("Find \"{word}\" in scrollback"),
            LinkAction::Find(word.to_string()),
        ),
    ]
}

/// Characters that make up a word worth looking up: letters, digits and
/// the joiners MUD keywords use (`ghoul-age`, `don't`, `cast_spell`).
fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '-' | '\'')
}

/// The word containing character `index` of `text`. A click lands on the
/// boundary nearest the pointer, so a click on a word's last letter can
/// report the position just after it; the character before is tried too.
fn word_at(text: &str, index: usize) -> Option<String> {
    let chars: Vec<char> = text.chars().collect();
    let hit = [index, index.wrapping_sub(1)]
        .into_iter()
        .find(|&i| chars.get(i).is_some_and(|&c| c.is_alphanumeric()))?;
    let mut start = hit;
    while start > 0 && is_word_char(chars[start - 1]) {
        start -= 1;
    }
    let mut end = hit;
    while end < chars.len() && is_word_char(chars[end]) {
        end += 1;
    }
    // Joiners only count inside a word: trim them off the ends.
    let word: String = chars[start..end].iter().collect();
    let word = word.trim_matches(|c: char| !c.is_alphanumeric());
    (!word.is_empty()).then(|| word.to_string())
}

/// A copy of `line` with search matches highlighted, if it has any.
fn mark_matches(line: &Line, number: u64, highlights: &Highlights<'_>) -> Option<Line> {
    let matches = highlights.matches;
    let start = matches.partition_point(|m| m.line < number);
    let end = matches.partition_point(|m| m.line <= number);
    if start == end {
        return None;
    }
    let mut marked = line.clone();
    for (index, found) in matches[start..end].iter().enumerate() {
        let bg = if highlights.current == Some(start + index) {
            CURRENT_MATCH_BG
        } else {
            MATCH_BG
        };
        marked.restyle(found.start, found.end, |style| {
            style.bg = bg;
            style.fg = Color::Rgb(255, 255, 255);
            style.inverse = false;
        });
    }
    Some(marked)
}

/// The actions a link offers, default first, with menu labels.
fn link_actions(link: &Link, text: &str) -> Vec<(String, LinkAction)> {
    match link {
        Link::Send {
            commands,
            hints,
            prompt,
        } => {
            // With more hints than commands, the first hint is the tooltip
            // and the rest label the commands (MXP convention).
            let labels = if hints.len() > commands.len() {
                &hints[1..]
            } else {
                &hints[..]
            };
            commands
                .iter()
                .enumerate()
                .map(|(i, command)| {
                    let command = command.replace("&text;", text);
                    let label = labels.get(i).cloned().unwrap_or_else(|| command.clone());
                    let action = if *prompt {
                        LinkAction::Prompt(command)
                    } else {
                        LinkAction::Send(command)
                    };
                    (label, action)
                })
                .collect()
        }
        Link::Url { href, .. } => vec![(href.clone(), LinkAction::OpenUrl(href.clone()))],
    }
}

fn rgb([r, g, b]: Rgb) -> Color32 {
    Color32::from_rgb(r, g, b)
}

fn cells(pixels: f32, cell: f32) -> usize {
    (pixels / cell).floor().clamp(1.0, 1000.0) as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_at_finds_the_clicked_word() {
        let text = "can use regenerate or bloodbuff, the";
        // Anywhere inside "regenerate" (chars 8..18).
        for index in 8..18 {
            assert_eq!(word_at(text, index).as_deref(), Some("regenerate"));
        }
        // Just past the last letter (nearest-boundary click) still counts.
        assert_eq!(word_at(text, 18).as_deref(), Some("regenerate"));
        // Trailing punctuation is not part of the word.
        assert_eq!(word_at(text, 25).as_deref(), Some("bloodbuff"));
    }

    #[test]
    fn word_at_keeps_joiners_inside_words_only() {
        assert_eq!(
            word_at("see ghoul-age now", 6).as_deref(),
            Some("ghoul-age")
        );
        assert_eq!(word_at("you don't", 5).as_deref(), Some("don't"));
        assert_eq!(word_at("'quoted'", 3).as_deref(), Some("quoted"));
        assert_eq!(word_at("cast_spell", 0).as_deref(), Some("cast_spell"));
    }

    #[test]
    fn word_at_ignores_blanks_and_punctuation() {
        assert_eq!(word_at("a  b", 2), None);
        assert_eq!(word_at("--- ***", 5), None);
        assert_eq!(word_at("", 0), None);
        assert_eq!(word_at("abc", 99), None);
    }

    #[test]
    fn word_menu_offers_help_first() {
        let items = word_actions("ghoul");
        assert_eq!(
            items[0],
            ("help ghoul".into(), LinkAction::Prompt("help ghoul".into()))
        );
        assert!(items.contains(&("Copy \"ghoul\"".into(), LinkAction::Copy("ghoul".into()))));
    }

    #[test]
    fn send_link_actions_substitute_text_and_label_with_hints() {
        let link = Link::Send {
            commands: vec!["get &text;".into(), "look &text;".into()],
            hints: vec!["Sword".into(), "Get it".into(), "Look at it".into()],
            prompt: false,
        };
        assert_eq!(
            link_actions(&link, "sword"),
            vec![
                ("Get it".into(), LinkAction::Send("get sword".into())),
                ("Look at it".into(), LinkAction::Send("look sword".into())),
            ]
        );
        let prompt = Link::Send {
            commands: vec!["say ".into()],
            hints: vec![],
            prompt: true,
        };
        assert_eq!(
            link_actions(&prompt, "x"),
            vec![("say ".into(), LinkAction::Prompt("say ".into()))]
        );
    }
}
