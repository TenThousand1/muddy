//! "Capture lines like this": turns a channel line the user right-clicked
//! into a capture trigger, with a guessed pattern and tag they can edit.

use eframe::egui;
use regex::Regex;

use muddy::automation::Trigger;
use muddy::config::Settings;

/// Panel new channel captures go to unless the user changes it.
const DEFAULT_PANEL: &str = "Chat";

#[derive(Debug, Default)]
pub struct CaptureDialog {
    open: bool,
    /// The line that was right-clicked, as an example to test against.
    line: String,
    pattern: String,
    tag: String,
    panel: String,
    /// Add to the session's profile (this MUD) rather than every MUD.
    to_profile: bool,
    /// Confirmation after adding, shown until the dialog closes.
    added: Option<String>,
}

impl CaptureDialog {
    /// Opens the dialog for `line`.
    pub fn open(&mut self, line: &str, has_profile: bool) {
        let (pattern, tag) = suggest(line);
        *self = Self {
            open: true,
            line: line.trim_end().to_string(),
            pattern,
            tag,
            panel: DEFAULT_PANEL.into(),
            to_profile: has_profile,
            added: None,
        };
    }

    /// `profile` is the active session's profile name, if it has one.
    pub fn show(&mut self, ctx: &egui::Context, settings: &mut Settings, profile: Option<&str>) {
        if !self.open {
            return;
        }
        let mut open = true;
        let mut close = false;
        egui::Window::new("Capture lines like this")
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_width(520.0)
            .show(ctx, |ui| {
                ui.label("Example line:");
                ui.label(egui::RichText::new(&self.line).monospace());
                ui.add_space(6.0);
                egui::Grid::new("capture_dialog")
                    .num_columns(2)
                    .spacing([8.0, 6.0])
                    .show(ui, |ui| {
                        ui.label("Pattern");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.pattern)
                                .font(egui::TextStyle::Monospace)
                                .desired_width(320.0),
                        )
                        .on_hover_text(
                            "A regular expression. \\S+ is any one word (the speaker), \
                             s? makes an s optional, ^ means the start of the line.",
                        );
                        ui.end_row();
                        ui.label("");
                        match Regex::new(&self.pattern) {
                            Ok(regex) if regex.is_match(&self.line) => {
                                ui.label("Matches the example line.");
                            }
                            Ok(_) => {
                                ui.colored_label(
                                    ui.visuals().warn_fg_color,
                                    "Does not match the example line.",
                                );
                            }
                            Err(_) => {
                                ui.colored_label(
                                    ui.visuals().error_fg_color,
                                    "Not a valid pattern.",
                                );
                            }
                        }
                        ui.end_row();
                        ui.label("Tag");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.tag)
                                .desired_width(120.0)
                                .hint_text("e.g. OOC"),
                        )
                        .on_hover_text("Shown as [OOC] in front of each captured line");
                        ui.end_row();
                        ui.label("Panel");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.panel)
                                .desired_width(120.0)
                                .hint_text(DEFAULT_PANEL),
                        )
                        .on_hover_text(
                            "Use the same panel for every channel to collect them together",
                        );
                        ui.end_row();
                        ui.label("For");
                        ui.horizontal(|ui| {
                            match profile {
                                Some(name) => {
                                    ui.radio_value(
                                        &mut self.to_profile,
                                        true,
                                        format!("{name} only"),
                                    );
                                }
                                None => {
                                    ui.add_enabled(
                                        false,
                                        egui::RadioButton::new(false, "this MUD only (no profile)"),
                                    );
                                }
                            }
                            ui.radio_value(&mut self.to_profile, false, "every MUD");
                        });
                        ui.end_row();
                    });
                ui.add_space(6.0);
                ui.weak("Lines are copied, never removed: they still show in the main output.");
                ui.separator();
                ui.horizontal(|ui| {
                    let valid = Regex::new(&self.pattern).is_ok()
                        && !self.pattern.trim().is_empty()
                        && !self.panel.trim().is_empty();
                    if ui
                        .add_enabled(valid, egui::Button::new("Add capture"))
                        .clicked()
                    {
                        let trigger = Trigger {
                            pattern: self.pattern.clone(),
                            regex: true,
                            capture: self.panel.trim().to_string(),
                            capture_tag: self.tag.trim().to_string(),
                            ..Trigger::default()
                        };
                        let target = profile
                            .filter(|_| self.to_profile)
                            .and_then(|name| settings.profiles.iter_mut().find(|p| p.name == name));
                        match target {
                            Some(found) => found.triggers.push(trigger),
                            None => settings.triggers.push(trigger),
                        }
                        self.added = Some(format!(
                            "Added. New lines like this now go to the {} panel.",
                            self.panel.trim()
                        ));
                    }
                    if ui.button("Close").clicked() {
                        close = true;
                    }
                    if let Some(note) = &self.added {
                        ui.label(note);
                    }
                });
            });
        if !open || close {
            self.open = false;
        }
    }
}

/// Guesses a capture pattern and tag for a channel line.
///
/// * `[Gossip] Bob: hi` or `(OOC) Bob: hi` → `^\[Gossip\]`, tag `Gossip`
/// * `Gilean OOCs 'cool cool'` → `^\S+ OOCs?\b`, tag `OOC`, which also
///   catches your own `You OOC '...'`
/// * `Bob tells you 'hi'` → `^\S+ tells?\b`, tag `TELL` (and `You tell Bob`)
pub fn suggest(line: &str) -> (String, String) {
    let line = line.trim();
    for (open, close) in [('[', ']'), ('(', ')'), ('<', '>'), ('{', '}')] {
        if let Some(rest) = line.strip_prefix(open)
            && let Some(end) = rest.find(close)
        {
            let label = &rest[..end];
            if !label.is_empty() && label.len() <= 24 {
                let pattern = format!("^{}", regex::escape(&format!("{open}{label}{close}")));
                return (pattern, label.trim().to_string());
            }
        }
    }
    let mut words = line.split_whitespace();
    if let (Some(_speaker), Some(verb)) = (words.next(), words.next()) {
        let verb = verb.trim_end_matches(|c: char| !c.is_alphanumeric());
        if !verb.is_empty() {
            // "OOCs" and "OOC", "tells" and "tell": the same channel from
            // someone else and from you.
            let stem = match verb.strip_suffix('s') {
                Some(stem) if !stem.is_empty() => stem,
                _ => verb,
            };
            let pattern = format!(r"^\S+ {}s?\b", regex::escape(stem));
            return (pattern, stem.to_uppercase());
        }
    }
    (format!("^{}", regex::escape(line)), String::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matches(pattern: &str, line: &str) -> bool {
        Regex::new(pattern).unwrap().is_match(line)
    }

    #[test]
    fn speaker_verb_channels_match_others_and_you() {
        let (pattern, tag) = suggest("Gilean OOCs 'cool cool'");
        assert_eq!(pattern, r"^\S+ OOCs?\b");
        assert_eq!(tag, "OOC");
        assert!(matches(
            &pattern,
            "Gilean OOCs 'but also currently using mudforge too'"
        ));
        assert!(matches(
            &pattern,
            "You OOC 'this is going back to how pueblo felt.'"
        ));
        assert!(!matches(&pattern, "A pelican's slash misses you. [0]"));
        assert!(!matches(&pattern, "Your thwack misses a pelican. [0]"));
    }

    #[test]
    fn tells_and_says() {
        let (pattern, tag) = suggest("Bob tells you 'hi'");
        assert_eq!(tag, "TELL");
        assert!(matches(&pattern, "You tell Bob 'hey'"));
        let (pattern, tag) = suggest("You say 'hello'");
        assert_eq!(tag, "SAY");
        assert!(matches(&pattern, "Bob says 'hello'"));
    }

    #[test]
    fn bracketed_channel_names() {
        let (pattern, tag) = suggest("[Gossip] Bob: anyone selling bread?");
        assert_eq!(pattern, r"^\[Gossip\]");
        assert_eq!(tag, "Gossip");
        assert!(matches(&pattern, "[Gossip] You: no"));
        let (pattern, tag) = suggest("(OOC) Ann: brb");
        assert_eq!(tag, "OOC");
        assert!(matches(&pattern, "(OOC) Bob: ok"));
    }

    #[test]
    fn odd_lines_still_give_a_valid_pattern() {
        for line in ["", "   ", "Hello", "*** [x", "a 'b'"] {
            let (pattern, _) = suggest(line);
            assert!(Regex::new(&pattern).is_ok(), "{line:?} -> {pattern}");
        }
    }
}
