//! Terminal engine: turns server bytes into styled lines.
//!
//! Processing stages, each its own module:
//!
//! 1. [`utf8`] — incremental UTF-8 decoding (characters split across reads).
//! 2. [`parser`] — ANSI escape sequence parsing.
//! 3. [`formatting`] — SGR attributes into a [`Style`].
//! 4. [`buffer`] — line assembly and bounded [`Scrollback`].
//!
//! [`palette`] maps styles to RGB at render time. Nothing here depends on the
//! GUI; the UI only reads [`Terminal::lines`] and [`Terminal::current_line`].

pub mod buffer;
pub mod formatting;
pub mod palette;
pub mod parser;
pub mod utf8;

use std::collections::VecDeque;

pub use buffer::{Line, LineKind, Scrollback, Span};
pub use formatting::{Color, Style};
pub use palette::{Palette, ResolvedColors, Rgb};
pub use parser::{AnsiEvent, AnsiParser};
pub use utf8::Utf8Decoder;

/// Default number of finished lines kept.
pub const DEFAULT_SCROLLBACK: usize = 10_000;
/// A line longer than this many characters is wrapped into a new line, so a
/// server that never sends a newline cannot grow one line without bound.
pub const MAX_LINE_CHARS: usize = 8_192;
const TAB_WIDTH: usize = 8;

/// Style used for commands echoed locally.
pub fn input_style() -> Style {
    Style {
        fg: Color::Indexed(11),
        ..Style::default()
    }
}

/// Style used for client messages such as "[Connected]".
pub fn system_style() -> Style {
    Style {
        fg: Color::Indexed(6),
        italic: true,
        ..Style::default()
    }
}

/// The terminal state for one session. See the module docs.
#[derive(Debug)]
pub struct Terminal {
    utf8: Utf8Decoder,
    parser: AnsiParser,
    style: Style,
    scrollback: Scrollback,
    /// The line being received (no newline yet). Shown live by the UI.
    current: Line,
    /// The last finished line is a prompt and nothing has followed it, so a
    /// typed command can be shown on the same line.
    prompt_open: bool,
    bells: u64,
    version: u64,
}

impl Default for Terminal {
    fn default() -> Self {
        Self::new(DEFAULT_SCROLLBACK)
    }
}

impl Terminal {
    pub fn new(max_lines: usize) -> Self {
        Self {
            utf8: Utf8Decoder::new(),
            parser: AnsiParser::new(),
            style: Style::default(),
            scrollback: Scrollback::new(max_lines),
            current: Line::default(),
            prompt_open: false,
            bells: 0,
            version: 0,
        }
    }

    /// Processes bytes from the server (Telnet already removed).
    pub fn feed(&mut self, bytes: &[u8]) {
        let text = self.utf8.decode(bytes);
        self.feed_text(&text);
    }

    fn feed_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        for event in self.parser.feed(text) {
            match event {
                AnsiEvent::Print(ch) => self.print(ch),
                AnsiEvent::Control('\n') => self.finish_line(LineKind::Output),
                // MUDs send "\r\n" or "\n\r"; a lone CR is not used to
                // overwrite lines, so it is ignored.
                AnsiEvent::Control('\r') => {}
                AnsiEvent::Control('\t') => {
                    let spaces = TAB_WIDTH - self.current.len() % TAB_WIDTH;
                    for _ in 0..spaces {
                        self.print(' ');
                    }
                }
                AnsiEvent::Control('\x08') => self.current.pop(),
                AnsiEvent::Control('\x07') => self.bells += 1,
                AnsiEvent::Control(_) => {}
                AnsiEvent::Sgr(params) => self.style.apply_sgr(&params),
            }
        }
        self.version += 1;
    }

    /// The server marked a prompt (Telnet GA/EOR): the partial line is
    /// complete even though no newline was sent.
    pub fn prompt(&mut self) {
        if !self.current.is_empty() {
            self.finish_line(LineKind::Prompt);
            self.version += 1;
        }
    }

    /// Shows a command the user sent. It goes after a pending prompt when
    /// there is one, otherwise on its own line.
    pub fn echo_input(&mut self, text: &str) {
        if !self.current.is_empty() {
            // A prompt without GA/EOR: still waiting on the same line.
            self.current.push_str(text, input_style());
            self.finish_line(LineKind::Input);
        } else if self.prompt_open {
            if let Some(line) = self.scrollback.last_mut() {
                line.push_str(text, input_style());
                line.kind = LineKind::Input;
            }
            self.prompt_open = false;
        } else {
            let mut line = Line::new(LineKind::Input);
            line.push_str(text, input_style());
            self.scrollback.push(line);
        }
        self.version += 1;
    }

    /// Adds a client message on its own line.
    pub fn system(&mut self, text: &str) {
        if !self.current.is_empty() {
            self.finish_line(LineKind::Output);
        }
        let mut line = Line::new(LineKind::System);
        line.push_str(text, system_style());
        self.scrollback.push(line);
        self.prompt_open = false;
        self.version += 1;
    }

    /// Resets per-connection decoding state (call on a new connection).
    /// Scrollback is kept.
    pub fn reset_stream(&mut self) {
        let rest = self.utf8.finish();
        self.feed_text(&rest);
        if !self.current.is_empty() {
            self.finish_line(LineKind::Output);
        }
        self.parser = AnsiParser::new();
        self.style = Style::default();
        self.prompt_open = false;
        self.version += 1;
    }

    pub fn clear(&mut self) {
        self.scrollback.clear();
        self.current = Line::default();
        self.prompt_open = false;
        self.version += 1;
    }

    /// Finished lines, oldest first.
    pub fn lines(&self) -> &VecDeque<Line> {
        self.scrollback.lines()
    }

    /// The line still being received; may be empty.
    pub fn current_line(&self) -> &Line {
        &self.current
    }

    /// See [`Scrollback::first_line_number`].
    pub fn first_line_number(&self) -> u64 {
        self.scrollback.first_line_number()
    }

    /// Increases on every change; lets the UI skip work when nothing changed.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// Number of BEL characters received.
    pub fn bells(&self) -> u64 {
        self.bells
    }

    /// The style that will apply to the next printed character.
    pub fn current_style(&self) -> Style {
        self.style
    }

    fn print(&mut self, ch: char) {
        if self.current.len() >= MAX_LINE_CHARS {
            self.finish_line(LineKind::Output);
        }
        self.prompt_open = false;
        self.current.push(ch, self.style);
    }

    fn finish_line(&mut self, kind: LineKind) {
        let mut line = std::mem::take(&mut self.current);
        line.kind = kind;
        self.scrollback.push(line);
        self.prompt_open = kind == LineKind::Prompt;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(terminal: &Terminal) -> Vec<String> {
        terminal.lines().iter().map(Line::text).collect()
    }

    #[test]
    fn lines_split_across_reads_are_joined() {
        let mut t = Terminal::default();
        t.feed(b"You see a dr");
        assert_eq!(t.current_line().text(), "You see a dr");
        t.feed(b"agon.\r\nNext");
        assert_eq!(texts(&t), ["You see a dragon."]);
        assert_eq!(t.current_line().text(), "Next");
    }

    #[test]
    fn blank_lines_are_kept() {
        let mut t = Terminal::default();
        t.feed(b"a\r\n\r\n\n\rb\n");
        assert_eq!(texts(&t), ["a", "", "", "b"]);
    }

    #[test]
    fn utf8_split_across_reads() {
        let mut t = Terminal::default();
        let bytes = "⚔ sword\n".as_bytes();
        t.feed(&bytes[..2]);
        t.feed(&bytes[2..]);
        assert_eq!(texts(&t), ["⚔ sword"]);
    }

    #[test]
    fn colors_create_spans_and_persist_across_lines() {
        let mut t = Terminal::default();
        t.feed(b"plain \x1b[1;31mred\nstill red\x1b[0m done\n");
        let first = &t.lines()[0];
        assert_eq!(first.spans.len(), 2);
        assert_eq!(first.spans[1].text, "red");
        assert_eq!(first.spans[1].style.fg, Color::Indexed(1));
        assert!(first.spans[1].style.bold);
        let second = &t.lines()[1];
        assert_eq!(second.spans[0].style.fg, Color::Indexed(1));
        assert_eq!(second.spans[1].style, Style::default());
    }

    #[test]
    fn escape_split_across_reads() {
        let mut t = Terminal::default();
        t.feed(b"a\x1b[3");
        t.feed(b"2mb\n");
        let line = &t.lines()[0];
        assert_eq!(line.text(), "ab");
        assert_eq!(line.spans[1].style.fg, Color::Indexed(2));
    }

    #[test]
    fn prompt_finishes_partial_line_and_takes_echo() {
        let mut t = Terminal::default();
        t.feed(b"HP:100> ");
        t.prompt();
        assert_eq!(texts(&t), ["HP:100> "]);
        assert_eq!(t.lines()[0].kind, LineKind::Prompt);
        assert!(t.current_line().is_empty());

        t.echo_input("look");
        assert_eq!(texts(&t), ["HP:100> look"]);
        assert_eq!(t.lines()[0].kind, LineKind::Input);
        assert_eq!(t.lines()[0].spans[1].style, input_style());

        // A second command has no open prompt: own line.
        t.echo_input("north");
        assert_eq!(texts(&t), ["HP:100> look", "north"]);
    }

    #[test]
    fn echo_after_prompt_without_ga() {
        let mut t = Terminal::default();
        t.feed(b"Name: ");
        t.echo_input("Bob");
        assert_eq!(texts(&t), ["Name: Bob"]);
    }

    #[test]
    fn output_after_prompt_closes_it() {
        let mut t = Terminal::default();
        t.feed(b"> ");
        t.prompt();
        t.feed(b"A rat arrives.\n");
        t.echo_input("kill rat");
        assert_eq!(texts(&t), ["> ", "A rat arrives.", "kill rat"]);
    }

    #[test]
    fn prompt_with_empty_line_does_nothing() {
        let mut t = Terminal::default();
        t.feed(b"text\n");
        t.prompt();
        assert_eq!(texts(&t), ["text"]);
    }

    #[test]
    fn tabs_and_backspace() {
        let mut t = Terminal::default();
        t.feed(b"ab\tc\nxy\x08z\n");
        assert_eq!(texts(&t), ["ab      c", "xz"]);
    }

    #[test]
    fn bell_is_counted_not_printed() {
        let mut t = Terminal::default();
        t.feed(b"ding\x07\n");
        assert_eq!(texts(&t), ["ding"]);
        assert_eq!(t.bells(), 1);
    }

    #[test]
    fn system_messages_get_their_own_line() {
        let mut t = Terminal::default();
        t.feed(b"partial");
        t.system("[Disconnected]");
        assert_eq!(texts(&t), ["partial", "[Disconnected]"]);
        assert_eq!(t.lines()[1].kind, LineKind::System);
    }

    #[test]
    fn overlong_line_is_wrapped() {
        let mut t = Terminal::default();
        t.feed(&vec![b'x'; MAX_LINE_CHARS + 5]);
        assert_eq!(t.lines().len(), 1);
        assert_eq!(t.lines()[0].len(), MAX_LINE_CHARS);
        assert_eq!(t.current_line().len(), 5);
    }

    #[test]
    fn reset_stream_flushes_partial_state() {
        let mut t = Terminal::default();
        t.feed(b"\x1b[31mhalf\xe2\x9a");
        t.reset_stream();
        assert_eq!(texts(&t), ["half\u{FFFD}"]);
        assert_eq!(t.current_style(), Style::default());
    }

    #[test]
    fn scrollback_limit_applies() {
        let mut t = Terminal::new(2);
        t.feed(b"1\n2\n3\n");
        assert_eq!(texts(&t), ["2", "3"]);
        assert_eq!(t.first_line_number(), 1);
    }

    #[test]
    fn version_changes_on_updates() {
        let mut t = Terminal::default();
        let v0 = t.version();
        t.feed(b"x");
        assert!(t.version() > v0);
    }
}
