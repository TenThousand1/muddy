//! MXP state for one session: line modes, open tags, custom elements and
//! entities. The [`Terminal`](super::Terminal) feeds printable characters
//! through [`MxpState::feed`] while MXP is enabled.
//!
//! Modes (`ESC [ n z`): 0 open line, 1 secure line, 2 locked line, 3 reset,
//! 4 temp secure (next tag only), 5 lock open, 6 lock secure, 7 lock locked.
//! Line modes revert to the default mode at the next newline. In OPEN mode
//! only formatting tags work; links and definitions need SECURE mode. In
//! LOCKED mode `<` and `&` are plain text.

use std::collections::HashMap;
use std::sync::Arc;

use super::buffer::Link;
use super::formatting::{Color, Style};
use crate::protocols::mxp::{self, Tag, Token};
use crate::telnet::{CLIENT_NAME, CLIENT_VERSION};

/// Longest tag or entity collected before giving up and printing it as text.
const MAX_TAG_LEN: usize = 1024;
const MAX_ENTITY_LEN: usize = 32;
/// Custom elements may nest other custom elements this deep.
const MAX_ELEMENT_DEPTH: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Open,
    Secure,
    Locked,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Lex {
    Text,
    Tag { text: String, quote: Option<char> },
    Entity(String),
}

#[derive(Debug, Clone)]
enum Effect {
    /// Marks the start of a custom element; definition tags sit above it.
    Element,
    Bold,
    Italic,
    Underline,
    Strike,
    Colors {
        fg: Option<Color>,
        bg: Option<Color>,
    },
    Link(Arc<Link>),
}

#[derive(Debug, Clone)]
struct Frame {
    name: String,
    effect: Effect,
    opened_in_open_mode: bool,
}

#[derive(Debug, Clone)]
struct Element {
    tags: Vec<Tag>,
    empty: bool,
}

/// What the terminal should do with MXP output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MxpOut {
    /// Print a character with the current MXP styling.
    Char(char),
    /// `<BR>`: end the line.
    LineBreak,
}

#[derive(Debug)]
pub struct MxpState {
    enabled: bool,
    default_mode: Mode,
    line_mode: Option<Mode>,
    temp_secure: bool,
    lex: Lex,
    frames: Vec<Frame>,
    elements: HashMap<String, Element>,
    entities: HashMap<String, String>,
    replies: Vec<String>,
}

impl Default for MxpState {
    fn default() -> Self {
        Self {
            enabled: false,
            default_mode: Mode::Open,
            line_mode: None,
            temp_secure: false,
            lex: Lex::Text,
            frames: Vec::new(),
            elements: HashMap::new(),
            entities: HashMap::new(),
            replies: Vec::new(),
        }
    }
}

impl MxpState {
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Turns MXP on or off; either way all state is reset.
    pub fn set_enabled(&mut self, enabled: bool) {
        *self = Self {
            enabled,
            ..Self::default()
        };
    }

    /// Lines to send back to the server (VERSION/SUPPORT answers).
    pub fn take_replies(&mut self) -> Vec<String> {
        std::mem::take(&mut self.replies)
    }

    fn mode(&self) -> Mode {
        self.line_mode.unwrap_or(self.default_mode)
    }

    /// Handles `ESC [ n z`.
    pub fn set_mode(&mut self, mode: u16) {
        match mode {
            0 => self.line_mode = Some(Mode::Open),
            1 => self.line_mode = Some(Mode::Secure),
            2 => self.line_mode = Some(Mode::Locked),
            3 => {
                self.frames.clear();
                self.default_mode = Mode::Open;
                self.line_mode = None;
            }
            4 => self.temp_secure = true,
            5 => {
                self.default_mode = Mode::Open;
                self.line_mode = None;
            }
            6 => {
                self.default_mode = Mode::Secure;
                self.line_mode = None;
            }
            7 => {
                self.default_mode = Mode::Locked;
                self.line_mode = None;
            }
            _ => {}
        }
    }

    /// Processes one printable character.
    pub fn feed(&mut self, ch: char) -> Vec<MxpOut> {
        let mut out = Vec::new();
        match std::mem::replace(&mut self.lex, Lex::Text) {
            Lex::Text => match ch {
                '<' if self.mode() != Mode::Locked => {
                    self.lex = Lex::Tag {
                        text: String::new(),
                        quote: None,
                    }
                }
                '&' if self.mode() != Mode::Locked => self.lex = Lex::Entity(String::new()),
                c => out.push(MxpOut::Char(c)),
            },
            Lex::Tag { mut text, quote } => match (ch, quote) {
                ('>', None) => self.tag(&text, &mut out),
                (c, Some(q)) if c == q => {
                    text.push(c);
                    self.lex = Lex::Tag { text, quote: None };
                }
                ('"' | '\'', None) => {
                    text.push(ch);
                    self.lex = Lex::Tag {
                        text,
                        quote: Some(ch),
                    };
                }
                (c, quote) if text.len() < MAX_TAG_LEN => {
                    text.push(c);
                    self.lex = Lex::Tag { text, quote };
                }
                (c, _) => {
                    out.push(MxpOut::Char('<'));
                    out.extend(text.chars().map(MxpOut::Char));
                    out.push(MxpOut::Char(c));
                }
            },
            Lex::Entity(mut name) => match ch {
                ';' => self.entity(&name, &mut out),
                c if (c.is_ascii_alphanumeric() || c == '#' || c == '_')
                    && name.len() < MAX_ENTITY_LEN =>
                {
                    name.push(c);
                    self.lex = Lex::Entity(name);
                }
                c => {
                    out.push(MxpOut::Char('&'));
                    out.extend(name.chars().map(MxpOut::Char));
                    // The character that ended the entity is processed normally.
                    out.extend(self.feed(c));
                }
            },
        }
        out
    }

    /// End of line: unfinished tags/entities are printed as text, line modes
    /// revert, and tags opened in OPEN mode close.
    pub fn newline(&mut self) -> Vec<MxpOut> {
        let mut out = Vec::new();
        match std::mem::replace(&mut self.lex, Lex::Text) {
            Lex::Text => {}
            Lex::Tag { text, .. } => {
                out.push(MxpOut::Char('<'));
                out.extend(text.chars().map(MxpOut::Char));
            }
            Lex::Entity(name) => {
                out.push(MxpOut::Char('&'));
                out.extend(name.chars().map(MxpOut::Char));
            }
        }
        if self.mode() == Mode::Open
            && let Some(first) = self.frames.iter().position(|f| f.opened_in_open_mode)
        {
            self.frames.truncate(first);
        }
        self.line_mode = None;
        self.temp_secure = false;
        out
    }

    /// Applies open MXP tags on top of the ANSI style.
    pub fn style(&self, base: Style) -> (Style, Option<Arc<Link>>) {
        let mut style = base;
        let mut link = None;
        for frame in &self.frames {
            match &frame.effect {
                Effect::Element => {}
                Effect::Bold => style.bold = true,
                Effect::Italic => style.italic = true,
                Effect::Underline => style.underline = true,
                Effect::Strike => style.strikethrough = true,
                Effect::Colors { fg, bg } => {
                    if let Some(fg) = fg {
                        style.fg = *fg;
                    }
                    if let Some(bg) = bg {
                        style.bg = *bg;
                    }
                }
                Effect::Link(l) => link = Some(l.clone()),
            }
        }
        (style, link)
    }

    fn entity(&mut self, name: &str, out: &mut Vec<MxpOut>) {
        let text = mxp::standard_entity(name)
            .or_else(|| self.entities.get(&name.to_ascii_lowercase()).cloned());
        match text {
            Some(text) => out.extend(text.chars().map(MxpOut::Char)),
            None => {
                out.push(MxpOut::Char('&'));
                out.extend(name.chars().map(MxpOut::Char));
                out.push(MxpOut::Char(';'));
            }
        }
    }

    fn tag(&mut self, text: &str, out: &mut Vec<MxpOut>) {
        let secure = self.mode() == Mode::Secure || self.temp_secure;
        self.temp_secure = false;
        match mxp::parse_tag(text) {
            None => {
                // Not a tag after all, e.g. "a < b > c": print it.
                out.push(MxpOut::Char('<'));
                out.extend(text.chars().map(MxpOut::Char));
                out.push(MxpOut::Char('>'));
            }
            Some(Token::Ignored) => {}
            Some(Token::Close(name)) => self.close(&name),
            Some(Token::Open(tag)) => {
                if secure || mxp::is_open_tag(&tag.name) || self.elements.contains_key(&tag.name) {
                    self.open(&tag, secure, 0, out);
                }
            }
            Some(Token::Element(tag)) if secure => self.define_element(&tag),
            Some(Token::Entity(tag)) if secure => self.define_entity(&tag),
            Some(Token::Element(_) | Token::Entity(_)) => {}
        }
    }

    fn push(&mut self, name: &str, effect: Effect, secure: bool) {
        self.frames.push(Frame {
            name: name.to_string(),
            effect,
            opened_in_open_mode: !secure,
        });
    }

    fn open(&mut self, tag: &Tag, secure: bool, depth: usize, out: &mut Vec<MxpOut>) {
        let color = |value: Option<&str>| {
            value
                .and_then(mxp::parse_color)
                .map(|[r, g, b]| Color::Rgb(r, g, b))
        };
        let name = tag.name.as_str();
        match name {
            "B" | "BOLD" | "STRONG" | "H" | "HIGH" => self.push(name, Effect::Bold, secure),
            "I" | "ITALIC" | "EM" => self.push(name, Effect::Italic, secure),
            "U" | "UNDERLINE" => self.push(name, Effect::Underline, secure),
            "S" | "STRIKEOUT" => self.push(name, Effect::Strike, secure),
            "C" | "COLOR" => {
                let effect = Effect::Colors {
                    fg: color(tag.get_or_positional("FORE", 0)),
                    bg: color(tag.get_or_positional("BACK", 1)),
                };
                self.push(name, effect, secure);
            }
            "FONT" => {
                let effect = Effect::Colors {
                    fg: color(tag.get("COLOR").or(tag.get("FORE"))),
                    bg: color(tag.get("BACK")),
                };
                self.push(name, effect, secure);
            }
            "BR" => out.push(MxpOut::LineBreak),
            "SBR" => out.push(MxpOut::Char(' ')),
            "SEND" if secure => {
                let split = |value: Option<&str>| -> Vec<String> {
                    value
                        .map(|v| v.split('|').map(str::to_string).collect())
                        .unwrap_or_default()
                };
                let mut commands = split(tag.get_or_positional("HREF", 0));
                if commands.is_empty() {
                    commands.push("&text;".to_string());
                }
                let link = Link::Send {
                    commands,
                    hints: split(tag.get_or_positional("HINT", 1)),
                    prompt: tag.flag("PROMPT"),
                };
                self.push(name, Effect::Link(Arc::new(link)), secure);
            }
            "A" if secure => {
                if let Some(href) = tag.get_or_positional("HREF", 0) {
                    let link = Link::Url {
                        href: href.to_string(),
                        hint: tag.get("HINT").map(str::to_string),
                    };
                    self.push(name, Effect::Link(Arc::new(link)), secure);
                }
            }
            "VERSION" if secure => self
                .replies
                .push(mxp::version_reply(CLIENT_NAME, CLIENT_VERSION)),
            "SUPPORT" if secure => self.replies.push(mxp::supports_reply()),
            custom => {
                let Some(element) = self.elements.get(custom).cloned() else {
                    return;
                };
                if depth >= MAX_ELEMENT_DEPTH {
                    return;
                }
                let before = self.frames.len();
                self.push(custom, Effect::Element, secure);
                for inner in &element.tags {
                    // Definitions were made in secure mode, so their tags are trusted.
                    self.open(inner, true, depth + 1, out);
                }
                if element.empty {
                    // An EMPTY element has no closing tag, so nothing it
                    // opened may stay open.
                    self.frames.truncate(before);
                }
            }
        }
    }

    /// `</NAME>`: closes the most recent NAME and everything opened after it.
    fn close(&mut self, name: &str) {
        if let Some(index) = self.frames.iter().rposition(|frame| frame.name == name) {
            self.frames.truncate(index);
        }
    }

    fn define_element(&mut self, tag: &Tag) {
        let Some(name) = tag.positional(0).map(str::to_ascii_uppercase) else {
            return;
        };
        if tag.flag("DELETE") {
            self.elements.remove(&name);
            return;
        }
        let definition = tag.get("TAG").or(tag.positional(1)).unwrap_or("");
        self.elements.insert(
            name,
            Element {
                tags: mxp::parse_definition(definition),
                empty: tag.flag("EMPTY"),
            },
        );
    }

    fn define_entity(&mut self, tag: &Tag) {
        let Some(name) = tag.positional(0).map(str::to_ascii_lowercase) else {
            return;
        };
        if tag.flag("DELETE") {
            self.entities.remove(&name);
        } else {
            let value = tag.positional(1).unwrap_or("").to_string();
            self.entities.insert(name, value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Feeds text (with `\n` handled as newline) and returns the printed
    /// text plus the style/link of each printed character.
    fn run(state: &mut MxpState, text: &str) -> Vec<(char, Style, Option<Arc<Link>>)> {
        let mut printed = Vec::new();
        for ch in text.chars() {
            let outs = if ch == '\n' {
                let mut outs = state.newline();
                outs.push(MxpOut::Char('\n'));
                outs
            } else {
                state.feed(ch)
            };
            for out in outs {
                if let MxpOut::Char(c) = out {
                    let (style, link) = state.style(Style::default());
                    printed.push((c, style, link));
                }
            }
        }
        printed
    }

    fn text(printed: &[(char, Style, Option<Arc<Link>>)]) -> String {
        printed.iter().map(|(c, _, _)| *c).collect()
    }

    fn enabled() -> MxpState {
        let mut state = MxpState::default();
        state.set_enabled(true);
        state
    }

    #[test]
    fn formatting_tags_in_open_mode() {
        let mut s = enabled();
        let printed = run(&mut s, "a<b>b</b><i>c</i><color red>d</color>");
        assert_eq!(text(&printed), "abcd");
        assert!(!printed[0].1.bold);
        assert!(printed[1].1.bold);
        assert!(printed[2].1.italic);
        assert_eq!(printed[3].1.fg, Color::Rgb(255, 0, 0));
    }

    #[test]
    fn entities() {
        let mut s = enabled();
        assert_eq!(
            text(&run(&mut s, "&lt;tag&gt; &amp; &#65; &bogus; a&b c")),
            "<tag> & A &bogus; a&b c"
        );
    }

    #[test]
    fn secure_tags_ignored_in_open_mode() {
        let mut s = enabled();
        let printed = run(&mut s, "<send look>look</send>");
        assert_eq!(text(&printed), "look");
        assert!(printed.iter().all(|(_, _, link)| link.is_none()));
    }

    #[test]
    fn send_link_in_secure_line() {
        let mut s = enabled();
        s.set_mode(1);
        let printed = run(
            &mut s,
            "Exits: <send href=\"north|look north\" hint=\"Go north|Look\">north</send>.",
        );
        assert_eq!(text(&printed), "Exits: north.");
        let link = printed[7].2.clone().expect("link on 'n'");
        assert_eq!(
            *link,
            Link::Send {
                commands: vec!["north".into(), "look north".into()],
                hints: vec!["Go north".into(), "Look".into()],
                prompt: false,
            }
        );
        assert!(printed[12].2.is_none());
        // All characters of the link share one Arc.
        assert!(Arc::ptr_eq(
            printed[7].2.as_ref().unwrap(),
            printed[11].2.as_ref().unwrap()
        ));
    }

    #[test]
    fn send_without_href_uses_text() {
        let mut s = enabled();
        s.set_mode(1);
        let printed = run(&mut s, "<send>get sword</send>");
        let link = printed[0].2.clone().unwrap();
        assert!(matches!(&*link, Link::Send { commands, .. } if commands == &["&text;"]));
    }

    #[test]
    fn line_modes_revert_at_newline() {
        let mut s = enabled();
        s.set_mode(1);
        run(&mut s, "x\n");
        // Back to open mode: SEND ignored.
        let printed = run(&mut s, "<send a>a</send>");
        assert!(printed[0].2.is_none());
        // Locked line: tags are text.
        s.set_mode(2);
        assert_eq!(text(&run(&mut s, "<b>&lt;")), "<b>&lt;");
    }

    #[test]
    fn temp_secure_applies_to_one_tag() {
        let mut s = enabled();
        s.set_mode(4);
        let printed = run(&mut s, "<send x>x</send><send y>y</send>");
        assert!(printed[0].2.is_some());
        assert!(printed[1].2.is_none());
    }

    #[test]
    fn open_mode_tags_close_at_newline() {
        let mut s = enabled();
        let printed = run(&mut s, "<b>bold\nplain");
        assert!(printed[0].1.bold);
        assert!(!printed.last().unwrap().1.bold);
    }

    #[test]
    fn custom_elements_and_entities() {
        let mut s = enabled();
        s.set_mode(6); // lock secure
        run(
            &mut s,
            "<!ELEMENT RName '<COLOR red><B>' FLAG=RoomName><!ENTITY hp 42>",
        );
        let printed = run(&mut s, "<RName>Square</RName> &hp;");
        assert_eq!(text(&printed), "Square 42");
        assert!(printed[0].1.bold);
        assert_eq!(printed[0].1.fg, Color::Rgb(255, 0, 0));
        assert!(!printed[7].1.bold);
    }

    #[test]
    fn definitions_need_secure_mode() {
        let mut s = enabled();
        run(&mut s, "<!ELEMENT X '<B>'>");
        let printed = run(&mut s, "<X>t</X>");
        assert!(!printed[0].1.bold);
    }

    #[test]
    fn close_tag_closes_nested() {
        let mut s = enabled();
        let printed = run(&mut s, "<b><i>x</b>y");
        assert!(printed[0].1.bold && printed[0].1.italic);
        assert!(!printed[1].1.bold && !printed[1].1.italic);
    }

    #[test]
    fn version_and_support_replies() {
        let mut s = enabled();
        s.set_mode(1);
        run(&mut s, "<VERSION><SUPPORT>");
        let replies = s.take_replies();
        assert_eq!(replies.len(), 2);
        assert!(replies[0].starts_with("\x1b[1z<VERSION MXP=1.0 CLIENT=MUDforge"));
        assert!(replies[1].contains("+SEND"));
    }

    #[test]
    fn not_a_tag_is_printed() {
        let mut s = enabled();
        assert_eq!(text(&run(&mut s, "1 < 2 >= 0")), "1 < 2 >= 0");
        assert_eq!(
            text(&run(&mut s, "unterminated <tag\nnext")),
            "unterminated <tag\nnext"
        );
    }

    #[test]
    fn reset_mode_closes_everything() {
        let mut s = enabled();
        run(&mut s, "<b>");
        s.set_mode(3);
        assert!(!run(&mut s, "x")[0].1.bold);
    }
}
