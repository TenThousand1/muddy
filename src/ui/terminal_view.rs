//! Renders a [`Terminal`] in egui.
//!
//! Lines are wrapped like a terminal: hard breaks every `columns`
//! characters, so every visual row has the same height. That lets the view
//! compute the scroll height arithmetically and lay out only the rows on
//! screen, even with a 10 000-line scrollback.

use eframe::egui::{self, Color32, FontId, Stroke, TextFormat, text::LayoutJob};
use mudforge::terminal::{Line, Palette, Rgb, Span, Terminal};

pub struct TerminalView {
    pub palette: Palette,
    pub font_size: f32,
}

impl Default for TerminalView {
    fn default() -> Self {
        Self {
            palette: Palette::default(),
            font_size: 14.0,
        }
    }
}

impl TerminalView {
    fn font(&self) -> FontId {
        FontId::monospace(self.font_size)
    }

    /// Draws the terminal and returns its size in character cells
    /// (columns, rows), for NAWS.
    pub fn show(&self, ui: &mut egui::Ui, terminal: &Terminal) -> (u16, u16) {
        let font = self.font();
        let (char_width, row_height) = ui.fonts_mut(|fonts| {
            (
                fonts.glyph_width(&font, 'M').max(1.0),
                fonts.row_height(&font).max(1.0),
            )
        });

        let mut size = (80, 24);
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
                let rows_of = |line: &Line| line.len().div_ceil(columns).max(1);
                let mut total_rows: usize = lines.iter().map(rows_of).sum();
                if !current.is_empty() {
                    total_rows += rows_of(current);
                }

                ui.scope(|ui| {
                    ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                    egui::ScrollArea::vertical()
                        .stick_to_bottom(true)
                        .auto_shrink([false, false])
                        .show_rows(ui, row_height, total_rows, |ui, visible| {
                            let all = lines.iter().chain((!current.is_empty()).then_some(current));
                            let mut row = 0;
                            for line in all {
                                let line_rows = rows_of(line);
                                if row + line_rows <= visible.start {
                                    row += line_rows;
                                    continue;
                                }
                                for part in 0..line_rows {
                                    if row >= visible.end {
                                        return;
                                    }
                                    if row >= visible.start {
                                        let job = self.row_job(line, part * columns, columns);
                                        ui.add(
                                            egui::Label::new(job)
                                                .wrap_mode(egui::TextWrapMode::Extend)
                                                .selectable(true),
                                        );
                                    }
                                    row += 1;
                                }
                            }
                        });
                });
            });
        size
    }

    /// Layout for `count` characters of `line` starting at character `start`.
    fn row_job(&self, line: &Line, start: usize, count: usize) -> LayoutJob {
        let font = self.font();
        let mut job = LayoutJob::default();
        let mut skip = start;
        let mut remaining = count;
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
            remaining -= text.chars().count();
            skip = 0;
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
        job
    }

    fn format(&self, span: &Span, font: &FontId) -> TextFormat {
        let colors = self.palette.resolve(&span.style);
        let fg = rgb(colors.fg);
        let mut format = TextFormat::simple(font.clone(), fg);
        format.italics = span.style.italic;
        if let Some(bg) = colors.bg {
            format.background = rgb(bg);
        }
        if span.style.underline {
            format.underline = Stroke::new(1.0_f32, fg);
        }
        if span.style.strikethrough {
            format.strikethrough = Stroke::new(1.0_f32, fg);
        }
        format
    }
}

fn rgb([r, g, b]: Rgb) -> Color32 {
    Color32::from_rgb(r, g, b)
}

fn cells(pixels: f32, cell: f32) -> usize {
    (pixels / cell).floor().clamp(1.0, 1000.0) as usize
}
