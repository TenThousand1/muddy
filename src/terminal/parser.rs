//! ANSI / ECMA-48 escape sequence parser.
//!
//! Works on decoded characters (after UTF-8 decoding), keeps its state between
//! calls, and reports printable characters, control characters and SGR
//! (Select Graphic Rendition) sequences. Other sequences — cursor movement,
//! erase, OSC titles, DCS strings — are recognized and skipped, because a MUD
//! client shows a scrolling log rather than a full-screen terminal.

/// Most parameters kept for one CSI sequence; extras are ignored.
const MAX_PARAMS: usize = 32;
/// Most characters kept for an OSC/DCS string (they are discarded anyway).
const MAX_STRING_LEN: usize = 4096;

/// One parsed unit of terminal output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnsiEvent {
    /// A printable character.
    Print(char),
    /// One of `\n`, `\r`, `\t`, BEL (`\x07`) or BS (`\x08`).
    Control(char),
    /// `ESC [ … m`. Each group holds a parameter and its `:` sub-parameters;
    /// missing numbers are 0. `ESC [ m` gives `[[0]]`.
    Sgr(Vec<Vec<u16>>),
    /// `ESC [ n z`: MXP line/mode control.
    MxpMode(u16),
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum State {
    #[default]
    Ground,
    /// After ESC.
    Escape,
    /// After ESC and an intermediate byte (e.g. `ESC ( B`).
    EscapeIntermediate,
    /// Inside `ESC [`.
    Csi,
    /// Inside a CSI sequence we will ignore (too long or malformed).
    CsiIgnore,
    /// Inside an OSC/DCS/SOS/PM/APC string.
    String,
    /// Saw ESC inside a string (expecting `\` to terminate).
    StringEscape,
}

/// Stateful ANSI parser. See the module docs.
#[derive(Debug, Default)]
pub struct AnsiParser {
    state: State,
    params: Vec<Vec<u16>>,
    current: Vec<u16>,
    number: u16,
    has_number: bool,
    /// CSI had a private marker (`?`, `>`…) or intermediate bytes.
    unusual: bool,
    string_len: usize,
}

impl AnsiParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// Parses `text`, returning events in order.
    pub fn feed(&mut self, text: &str) -> Vec<AnsiEvent> {
        let mut events = Vec::new();
        for ch in text.chars() {
            self.step(ch, &mut events);
        }
        events
    }

    /// True when not in the middle of an escape sequence.
    pub fn is_idle(&self) -> bool {
        self.state == State::Ground
    }

    fn step(&mut self, ch: char, events: &mut Vec<AnsiEvent>) {
        const ESC: char = '\x1b';
        self.state = match self.state {
            State::Ground => match ch {
                ESC => State::Escape,
                c if is_control(c) => {
                    push_control(c, events);
                    State::Ground
                }
                c => {
                    events.push(AnsiEvent::Print(c));
                    State::Ground
                }
            },
            State::Escape => match ch {
                '[' => {
                    self.start_csi();
                    State::Csi
                }
                ']' | 'P' | 'X' | '^' | '_' => {
                    self.string_len = 0;
                    State::String
                }
                ESC => State::Escape,
                '\x20'..='\x2f' => State::EscapeIntermediate,
                c if is_control(c) => {
                    push_control(c, events);
                    State::Escape
                }
                // Any other final byte ends a two-character sequence we ignore;
                // a non-ASCII character aborts the sequence and is printed.
                c if c.is_ascii() => State::Ground,
                c => {
                    events.push(AnsiEvent::Print(c));
                    State::Ground
                }
            },
            State::EscapeIntermediate => match ch {
                ESC => State::Escape,
                '\x20'..='\x2f' => State::EscapeIntermediate,
                c if is_control(c) => {
                    push_control(c, events);
                    State::EscapeIntermediate
                }
                _ => State::Ground,
            },
            State::Csi | State::CsiIgnore => self.csi(ch, events),
            State::String => match ch {
                '\x07' => State::Ground,
                ESC => State::StringEscape,
                _ => {
                    self.string_len += 1;
                    if self.string_len > MAX_STRING_LEN {
                        State::Ground
                    } else {
                        State::String
                    }
                }
            },
            State::StringEscape => match ch {
                '\\' => State::Ground,
                // ESC followed by something else: the string ended and a new
                // escape sequence starts.
                _ => {
                    self.state = State::Escape;
                    self.step(ch, events);
                    return;
                }
            },
        };
    }

    fn start_csi(&mut self) {
        self.params.clear();
        self.current.clear();
        self.number = 0;
        self.has_number = false;
        self.unusual = false;
    }

    fn csi(&mut self, ch: char, events: &mut Vec<AnsiEvent>) -> State {
        let ignoring = self.state == State::CsiIgnore;
        match ch {
            '0'..='9' => {
                let digit = ch as u16 - u16::from(b'0');
                self.number = self.number.saturating_mul(10).saturating_add(digit);
                self.has_number = true;
                self.state
            }
            ':' => {
                self.end_subparameter();
                self.state
            }
            ';' => {
                self.end_parameter();
                if self.params.len() > MAX_PARAMS {
                    State::CsiIgnore
                } else {
                    self.state
                }
            }
            '<'..='?' | '\x20'..='\x2f' => {
                self.unusual = true;
                self.state
            }
            '\x40'..='\x7e' => {
                self.end_parameter();
                if !self.unusual && !ignoring {
                    match ch {
                        'm' => events.push(AnsiEvent::Sgr(std::mem::take(&mut self.params))),
                        'z' => {
                            let mode = self.params.first().and_then(|g| g.first()).copied();
                            events.push(AnsiEvent::MxpMode(mode.unwrap_or(0)));
                        }
                        _ => {}
                    }
                }
                State::Ground
            }
            '\x1b' => State::Escape,
            c if is_control(c) => {
                // Controls inside CSI are executed immediately (ECMA-48).
                push_control(c, events);
                self.state
            }
            // Anything else is malformed; drop the sequence.
            _ => State::Ground,
        }
    }

    fn end_subparameter(&mut self) {
        self.current.push(self.number);
        self.number = 0;
        self.has_number = false;
    }

    fn end_parameter(&mut self) {
        self.end_subparameter();
        let group = std::mem::take(&mut self.current);
        if self.params.len() <= MAX_PARAMS {
            self.params.push(group);
        }
    }
}

/// C0 controls, DEL and C1 controls.
fn is_control(c: char) -> bool {
    matches!(c, '\0'..='\x1f' | '\x7f' | '\u{80}'..='\u{9f}')
}

fn push_control(c: char, events: &mut Vec<AnsiEvent>) {
    if matches!(c, '\n' | '\r' | '\t' | '\x07' | '\x08') {
        events.push(AnsiEvent::Control(c));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use AnsiEvent::{Control, Print, Sgr};

    fn parse(text: &str) -> Vec<AnsiEvent> {
        AnsiParser::new().feed(text)
    }

    fn prints(text: &str) -> Vec<AnsiEvent> {
        text.chars().map(Print).collect()
    }

    #[test]
    fn plain_text_and_controls() {
        let mut expected = prints("a");
        expected.extend([Control('\r'), Control('\n'), Control('\t')]);
        expected.extend(prints("é"));
        assert_eq!(parse("a\r\n\té"), expected);
    }

    #[test]
    fn other_c0_controls_are_dropped() {
        assert_eq!(parse("a\x01\x0cb\x7f"), prints("ab"));
    }

    #[test]
    fn sgr_parameters() {
        assert_eq!(parse("\x1b[m"), vec![Sgr(vec![vec![0]])]);
        assert_eq!(parse("\x1b[0m"), vec![Sgr(vec![vec![0]])]);
        assert_eq!(parse("\x1b[1;31m"), vec![Sgr(vec![vec![1], vec![31]])]);
        assert_eq!(parse("\x1b[;4m"), vec![Sgr(vec![vec![0], vec![4]])]);
    }

    #[test]
    fn sgr_colon_subparameters() {
        assert_eq!(
            parse("\x1b[38:2::10:20:30m"),
            vec![Sgr(vec![vec![38, 2, 0, 10, 20, 30]])]
        );
        assert_eq!(parse("\x1b[4:3m"), vec![Sgr(vec![vec![4, 3]])]);
    }

    #[test]
    fn non_sgr_sequences_are_skipped() {
        let mut expected = prints("a");
        expected.extend(prints("b"));
        expected.extend(prints("c"));
        expected.extend(prints("d"));
        assert_eq!(parse("a\x1b[2Jb\x1b[?25lc\x1b(Bd"), expected);
    }

    #[test]
    fn mxp_mode_sequence() {
        assert_eq!(parse("\x1b[1z"), vec![AnsiEvent::MxpMode(1)]);
        assert_eq!(parse("\x1b[z"), vec![AnsiEvent::MxpMode(0)]);
    }

    #[test]
    fn private_sgr_is_ignored() {
        assert_eq!(parse("\x1b[>4;2m"), vec![]);
    }

    #[test]
    fn osc_strings_are_skipped() {
        assert_eq!(parse("\x1b]0;Title\x07x"), prints("x"));
        assert_eq!(
            parse("\x1b]8;;http://a\x1b\\link\x1b]8;;\x1b\\"),
            prints("link")
        );
    }

    #[test]
    fn string_interrupted_by_new_escape() {
        assert_eq!(
            parse("\x1b]0;t\x1b[1mx"),
            vec![Sgr(vec![vec![1]]), Print('x')]
        );
    }

    #[test]
    fn huge_numbers_saturate() {
        assert_eq!(parse("\x1b[99999999m"), vec![Sgr(vec![vec![u16::MAX]])]);
    }

    #[test]
    fn too_many_parameters_are_dropped() {
        let sequence = format!("\x1b[{}m!", "1;".repeat(100));
        assert_eq!(parse(&sequence), prints("!"));
    }

    #[test]
    fn escape_split_across_calls() {
        let mut parser = AnsiParser::new();
        assert_eq!(parser.feed("x\x1b"), prints("x"));
        assert!(!parser.is_idle());
        assert_eq!(parser.feed("[3"), vec![]);
        assert_eq!(parser.feed("2mY"), vec![Sgr(vec![vec![32]]), Print('Y')]);
        assert!(parser.is_idle());
    }

    #[test]
    fn controls_inside_csi_are_executed() {
        assert_eq!(
            parse("\x1b[1\n;2m"),
            vec![Control('\n'), Sgr(vec![vec![1], vec![2]])]
        );
    }

    #[test]
    fn non_ascii_aborts_escape() {
        assert_eq!(parse("\x1bé"), prints("é"));
        assert_eq!(parse("\x1b[1é"), vec![]);
    }
}
