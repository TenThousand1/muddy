//! Triggers: react to lines from the server.
//!
//! A trigger matches a completed line (or prompt) by plain text or regex and
//! can send commands (`$0`…`$9` are the match and its capture groups),
//! highlight the matched text, gag (hide) the line, and/or copy the line to a
//! named capture panel.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};

use super::alias::substitute;
use crate::protocols::mxp::parse_color;

/// A user-defined trigger, as stored in settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Trigger {
    pub enabled: bool,
    pub pattern: String,
    /// `pattern` is a regular expression (otherwise plain text).
    pub regex: bool,
    pub ignore_case: bool,
    /// Commands to send; may use the command separator and `$n` captures.
    pub send: String,
    /// Highlight colors for the matched text: `#RRGGBB` or a color name.
    pub highlight_fg: String,
    pub highlight_bg: String,
    /// Hide the line.
    pub gag: bool,
    /// Copy the line to this capture panel (empty = none).
    pub capture: String,
    /// Label put in front of captured lines, e.g. `OOC` shows `[OOC] ...`.
    pub capture_tag: String,
}

impl Default for Trigger {
    fn default() -> Self {
        Self {
            enabled: true,
            pattern: String::new(),
            regex: false,
            ignore_case: false,
            send: String::new(),
            highlight_fg: String::new(),
            highlight_bg: String::new(),
            gag: false,
            capture: String::new(),
            capture_tag: String::new(),
        }
    }
}

/// A highlighted character range in a line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Highlight {
    /// Character (not byte) offsets.
    pub start: usize,
    pub end: usize,
    pub fg: Option<[u8; 3]>,
    pub bg: Option<[u8; 3]>,
}

/// Everything the matching triggers want done with one line.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TriggerOutcome {
    /// Command text to send (before splitting/alias expansion).
    pub commands: Vec<String>,
    pub highlights: Vec<Highlight>,
    pub gag: bool,
    /// (capture panel, tag) pairs, one per panel.
    pub captures: Vec<(String, String)>,
}

impl TriggerOutcome {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

struct Compiled {
    regex: Regex,
    send: String,
    fg: Option<[u8; 3]>,
    bg: Option<[u8; 3]>,
    gag: bool,
    capture: String,
    capture_tag: String,
}

/// Compiled, enabled triggers.
#[derive(Default)]
pub struct TriggerSet {
    triggers: Vec<Compiled>,
    pub errors: Vec<String>,
}

impl std::fmt::Debug for TriggerSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TriggerSet")
            .field("count", &self.triggers.len())
            .field("errors", &self.errors)
            .finish()
    }
}

impl TriggerSet {
    pub fn new<'a>(lists: impl IntoIterator<Item = &'a [Trigger]>) -> Self {
        let mut set = Self::default();
        for trigger in lists.into_iter().flatten() {
            if !trigger.enabled || trigger.pattern.is_empty() {
                continue;
            }
            let source = if trigger.regex {
                trigger.pattern.clone()
            } else {
                regex::escape(&trigger.pattern)
            };
            let regex = match RegexBuilder::new(&source)
                .case_insensitive(trigger.ignore_case)
                .build()
            {
                Ok(regex) => regex,
                Err(error) => {
                    set.errors
                        .push(format!("trigger /{}/: {error}", trigger.pattern));
                    continue;
                }
            };
            let color = |text: &str, set: &mut TriggerSet| {
                if text.trim().is_empty() {
                    return None;
                }
                let color = parse_color(text);
                if color.is_none() {
                    set.errors.push(format!(
                        "trigger /{}/: unknown color {text:?}",
                        trigger.pattern
                    ));
                }
                color
            };
            let fg = color(&trigger.highlight_fg, &mut set);
            let bg = color(&trigger.highlight_bg, &mut set);
            set.triggers.push(Compiled {
                regex,
                send: trigger.send.clone(),
                fg,
                bg,
                gag: trigger.gag,
                capture: trigger.capture.trim().to_string(),
                capture_tag: trigger.capture_tag.trim().to_string(),
            });
        }
        set
    }

    pub fn len(&self) -> usize {
        self.triggers.len()
    }

    pub fn is_empty(&self) -> bool {
        self.triggers.is_empty()
    }

    /// Runs every trigger against `line` (plain text, no colors).
    pub fn run(&self, line: &str) -> TriggerOutcome {
        let mut outcome = TriggerOutcome::default();
        for trigger in &self.triggers {
            let Some(captures) = trigger.regex.captures(line) else {
                continue;
            };
            if !trigger.send.trim().is_empty() {
                let groups: Vec<&str> = captures
                    .iter()
                    .map(|group| group.map_or("", |m| m.as_str()))
                    .collect();
                outcome
                    .commands
                    .push(substitute(&trigger.send, "", &groups[1..], Some(groups[0])));
            }
            if trigger.fg.is_some() || trigger.bg.is_some() {
                for found in trigger.regex.find_iter(line) {
                    let start = line[..found.start()].chars().count();
                    let end = start + found.as_str().chars().count();
                    if end > start {
                        outcome.highlights.push(Highlight {
                            start,
                            end,
                            fg: trigger.fg,
                            bg: trigger.bg,
                        });
                    }
                }
            }
            outcome.gag |= trigger.gag;
            // First matching trigger per panel wins (and sets the tag).
            if !trigger.capture.is_empty()
                && !outcome
                    .captures
                    .iter()
                    .any(|(panel, _)| *panel == trigger.capture)
            {
                outcome
                    .captures
                    .push((trigger.capture.clone(), trigger.capture_tag.clone()));
            }
        }
        outcome
    }
}

/// Limits how many commands triggers may send, so a trigger that matches
/// its own output (or a hostile server) cannot flood the connection.
#[derive(Debug)]
pub struct RateLimiter {
    window: Duration,
    max: usize,
    sent: VecDeque<Instant>,
}

impl Default for RateLimiter {
    /// 20 commands per 2 seconds.
    fn default() -> Self {
        Self::new(20, Duration::from_secs(2))
    }
}

impl RateLimiter {
    pub fn new(max: usize, window: Duration) -> Self {
        Self {
            window,
            max,
            sent: VecDeque::new(),
        }
    }

    /// Records one send at `now` if allowed.
    pub fn allow(&mut self, now: Instant) -> bool {
        while self
            .sent
            .front()
            .is_some_and(|&t| now.duration_since(t) >= self.window)
        {
            self.sent.pop_front();
        }
        if self.sent.len() >= self.max {
            return false;
        }
        self.sent.push_back(now);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trigger(pattern: &str) -> Trigger {
        Trigger {
            pattern: pattern.into(),
            ..Trigger::default()
        }
    }

    fn set(triggers: &[Trigger]) -> TriggerSet {
        TriggerSet::new([triggers])
    }

    #[test]
    fn plain_text_trigger_sends_and_escapes_regex_characters() {
        let s = set(&[Trigger {
            send: "drink potion".into(),
            ..trigger("You are bleeding (badly).")
        }]);
        assert_eq!(
            s.run("You are bleeding (badly).").commands,
            ["drink potion"]
        );
        assert!(s.run("You are bleeding XbadlyX.").is_empty());
    }

    #[test]
    fn regex_captures_in_send() {
        let s = set(&[Trigger {
            regex: true,
            send: "say hi $1;bow $1".into(),
            ..trigger(r"^(\w+) arrives from the (\w+)\.$")
        }]);
        assert_eq!(
            s.run("Bob arrives from the north.").commands,
            ["say hi Bob;bow Bob"]
        );
    }

    #[test]
    fn ignore_case() {
        let s = set(&[Trigger {
            ignore_case: true,
            gag: true,
            ..trigger("spam")
        }]);
        assert!(s.run("SPAM SPAM").gag);
    }

    #[test]
    fn highlights_every_match_with_char_offsets() {
        let s = set(&[Trigger {
            highlight_fg: "red".into(),
            ..trigger("gold")
        }]);
        let outcome = s.run("é gold and gold");
        assert_eq!(
            outcome.highlights,
            vec![
                Highlight {
                    start: 2,
                    end: 6,
                    fg: Some([255, 0, 0]),
                    bg: None
                },
                Highlight {
                    start: 11,
                    end: 15,
                    fg: Some([255, 0, 0]),
                    bg: None
                },
            ]
        );
        assert!(outcome.commands.is_empty());
    }

    #[test]
    fn captures_are_collected_once() {
        let s = set(&[
            Trigger {
                capture: "Chat".into(),
                capture_tag: "SAY".into(),
                ..trigger("says")
            },
            Trigger {
                capture: "Chat".into(),
                ..trigger("Bob")
            },
        ]);
        // One copy per panel; the first matching trigger sets the tag.
        assert_eq!(
            s.run("Bob says hi").captures,
            [("Chat".to_string(), "SAY".to_string())]
        );
    }

    #[test]
    fn invalid_patterns_and_colors_are_reported() {
        let s = set(&[
            Trigger {
                regex: true,
                ..trigger("(")
            },
            Trigger {
                highlight_fg: "notacolor".into(),
                ..trigger("x")
            },
        ]);
        assert_eq!(s.len(), 1);
        assert_eq!(s.errors.len(), 2);
    }

    #[test]
    fn rate_limiter_window() {
        let mut limiter = RateLimiter::new(3, Duration::from_secs(1));
        let t0 = Instant::now();
        assert!(limiter.allow(t0));
        assert!(limiter.allow(t0));
        assert!(limiter.allow(t0));
        assert!(!limiter.allow(t0 + Duration::from_millis(500)));
        assert!(limiter.allow(t0 + Duration::from_secs(1)));
    }
}
