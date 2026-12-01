//! Styled lines and the bounded scrollback that holds them.

use std::collections::VecDeque;
use std::sync::Arc;

use super::formatting::Style;

/// A clickable MXP link attached to text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Link {
    /// `<SEND>`: commands to send. The first is the default (left click);
    /// all are offered on right click. `&text;` in a command stands for the
    /// link's own text. With `prompt`, the command goes into the input box
    /// instead of being sent.
    Send {
        commands: Vec<String>,
        hints: Vec<String>,
        prompt: bool,
    },
    /// `<A>`: a web link.
    Url { href: String, hint: Option<String> },
}

impl Link {
    /// Tooltip text.
    pub fn hint(&self) -> Option<&str> {
        match self {
            Link::Send {
                hints, commands, ..
            } => hints.first().or(commands.first()).map(String::as_str),
            Link::Url { href, hint } => Some(hint.as_deref().unwrap_or(href)),
        }
    }
}

/// A run of text with one style (and optionally one link).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub style: Style,
    /// Spans that are parts of the same link share one `Arc`.
    pub link: Option<Arc<Link>>,
}

fn same_link(a: &Option<Arc<Link>>, b: &Option<Arc<Link>>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        _ => false,
    }
}

/// Where a line came from.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LineKind {
    /// Normal server output.
    #[default]
    Output,
    /// Server output ended by a prompt marker (GA/EOR), not a newline.
    Prompt,
    /// Contains a command the user typed (possibly after a prompt).
    Input,
    /// A message from the client itself, e.g. "[Connected]".
    System,
}

/// One line of output made of styled spans.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Line {
    pub spans: Vec<Span>,
    pub kind: LineKind,
    chars: usize,
}

impl Line {
    pub fn new(kind: LineKind) -> Self {
        Self {
            kind,
            ..Self::default()
        }
    }

    /// Appends one character, merging with the last span when the style matches.
    pub fn push(&mut self, ch: char, style: Style) {
        self.push_linked(ch, style, None);
    }

    /// Appends one character that may belong to a link.
    pub fn push_linked(&mut self, ch: char, style: Style, link: Option<Arc<Link>>) {
        match self.spans.last_mut() {
            Some(span) if span.style == style && same_link(&span.link, &link) => span.text.push(ch),
            _ => self.spans.push(Span {
                text: ch.to_string(),
                style,
                link,
            }),
        }
        self.chars += 1;
    }

    /// The full text of a link: all spans in this line sharing it.
    pub fn link_text(&self, link: &Arc<Link>) -> String {
        self.spans
            .iter()
            .filter(|span| span.link.as_ref().is_some_and(|l| Arc::ptr_eq(l, link)))
            .map(|span| span.text.as_str())
            .collect()
    }

    pub fn push_str(&mut self, text: &str, style: Style) {
        for ch in text.chars() {
            self.push(ch, style);
        }
    }

    /// Removes the last character (for backspace).
    pub fn pop(&mut self) {
        if let Some(span) = self.spans.last_mut() {
            span.text.pop();
            self.chars -= 1;
            if span.text.is_empty() {
                self.spans.pop();
            }
        }
    }

    /// Number of characters (not bytes).
    pub fn len(&self) -> usize {
        self.chars
    }

    pub fn is_empty(&self) -> bool {
        self.chars == 0
    }

    /// The text without styling.
    pub fn text(&self) -> String {
        self.spans.iter().map(|span| span.text.as_str()).collect()
    }
}

/// Bounded list of finished lines. Oldest lines are dropped first.
#[derive(Debug, Clone)]
pub struct Scrollback {
    lines: VecDeque<Line>,
    max_lines: usize,
    dropped: u64,
}

impl Scrollback {
    pub fn new(max_lines: usize) -> Self {
        Self {
            lines: VecDeque::new(),
            max_lines: max_lines.max(1),
            dropped: 0,
        }
    }

    pub fn push(&mut self, line: Line) {
        self.lines.push_back(line);
        while self.lines.len() > self.max_lines {
            self.lines.pop_front();
            self.dropped += 1;
        }
    }

    pub fn lines(&self) -> &VecDeque<Line> {
        &self.lines
    }

    pub fn last_mut(&mut self) -> Option<&mut Line> {
        self.lines.back_mut()
    }

    pub fn len(&self) -> usize {
        self.lines.len()
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    /// How many lines have been dropped from the front so far. The line at
    /// index `i` of [`lines`](Self::lines) is line number `dropped + i` since
    /// the start; renderers use this to keep per-line caches aligned.
    pub fn first_line_number(&self) -> u64 {
        self.dropped
    }

    pub fn max_lines(&self) -> usize {
        self.max_lines
    }

    pub fn clear(&mut self) {
        self.dropped += self.lines.len() as u64;
        self.lines.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::formatting::Color;

    #[test]
    fn spans_merge_by_style() {
        let red = Style {
            fg: Color::Indexed(1),
            ..Style::default()
        };
        let mut line = Line::default();
        line.push_str("ab", Style::default());
        line.push_str("cd", red);
        line.push('e', red);
        assert_eq!(line.spans.len(), 2);
        assert_eq!(line.spans[1].text, "cde");
        assert_eq!(line.text(), "abcde");
        assert_eq!(line.len(), 5);
    }

    #[test]
    fn pop_removes_characters_and_empty_spans() {
        let mut line = Line::default();
        line.push('a', Style::default());
        line.push(
            'é',
            Style {
                bold: true,
                ..Style::default()
            },
        );
        line.pop();
        assert_eq!(line.spans.len(), 1);
        assert_eq!(line.text(), "a");
        line.pop();
        line.pop();
        assert!(line.is_empty());
    }

    #[test]
    fn scrollback_drops_oldest_and_counts() {
        let mut scrollback = Scrollback::new(3);
        for n in 0..5 {
            let mut line = Line::default();
            line.push_str(&n.to_string(), Style::default());
            scrollback.push(line);
        }
        assert_eq!(scrollback.len(), 3);
        assert_eq!(scrollback.first_line_number(), 2);
        assert_eq!(scrollback.lines()[0].text(), "2");
        scrollback.clear();
        assert_eq!(scrollback.first_line_number(), 5);
    }
}
