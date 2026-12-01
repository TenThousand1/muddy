//! MXP (MUD eXtension Protocol, option 91): tag, attribute, entity and color
//! parsing. Pure functions; the stateful part (line modes, open tags,
//! custom elements) lives in [`crate::terminal::mxp`].

/// A parsed opening tag, e.g. `<SEND href="look" hint="Look">`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tag {
    /// Upper-cased tag name.
    pub name: String,
    pub attrs: Vec<Attr>,
}

/// One attribute: `name=value`, or a bare `value` (positional / flag).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attr {
    /// Upper-cased name, `None` for positional values.
    pub name: Option<String>,
    pub value: String,
}

impl Tag {
    /// Named attribute value (case-insensitive).
    pub fn get(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|attr| {
                attr.name
                    .as_deref()
                    .is_some_and(|n| n.eq_ignore_ascii_case(name))
            })
            .map(|attr| attr.value.as_str())
    }

    /// The `index`-th positional value.
    pub fn positional(&self, index: usize) -> Option<&str> {
        self.attrs
            .iter()
            .filter(|attr| attr.name.is_none())
            .nth(index)
            .map(|attr| attr.value.as_str())
    }

    /// Named value, falling back to the `index`-th positional value.
    pub fn get_or_positional(&self, name: &str, index: usize) -> Option<&str> {
        self.get(name).or_else(|| self.positional(index))
    }

    /// True if a bare flag such as `PROMPT` or `EMPTY` is present.
    pub fn flag(&self, name: &str) -> bool {
        self.attrs
            .iter()
            .any(|attr| attr.name.is_none() && attr.value.eq_ignore_ascii_case(name))
    }
}

/// What the text between `<` and `>` means.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Token {
    Open(Tag),
    /// `</NAME>`, upper-cased.
    Close(String),
    /// `<!ELEMENT name 'definition' …>`.
    Element(Tag),
    /// `<!ENTITY name value …>`.
    Entity(Tag),
    /// Comments and unsupported `<!…>` declarations.
    Ignored,
}

/// Parses the inside of a tag (without the angle brackets).
pub fn parse_tag(inner: &str) -> Option<Token> {
    let inner = inner.trim();
    if inner.is_empty() {
        return None;
    }
    if inner.starts_with("!--") {
        return Some(Token::Ignored);
    }
    if let Some(rest) = inner.strip_prefix('/') {
        let name = rest.split_whitespace().next()?.to_ascii_uppercase();
        return Some(Token::Close(name));
    }
    if let Some(rest) = inner.strip_prefix('!') {
        let mut words = tokenize(rest);
        if words.is_empty() {
            return Some(Token::Ignored);
        }
        let kind = words.remove(0).value.to_ascii_uppercase();
        let tag = Tag {
            name: kind.clone(),
            attrs: words,
        };
        return Some(match kind.as_str() {
            "ELEMENT" | "EL" => Token::Element(tag),
            "ENTITY" | "EN" => Token::Entity(tag),
            _ => Token::Ignored,
        });
    }
    // A trailing "/" marks an empty tag (<BR/>); it has no meaning here.
    let inner = inner.strip_suffix('/').unwrap_or(inner);
    let mut words = tokenize(inner);
    if words.is_empty() || words[0].name.is_some() {
        return None;
    }
    let name = words.remove(0).value.to_ascii_uppercase();
    let valid = name.starts_with(|c: char| c.is_ascii_alphabetic())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if !valid {
        return None;
    }
    Some(Token::Open(Tag { name, attrs: words }))
}

/// Splits attributes, honoring `'…'` and `"…"` quoting.
fn tokenize(text: &str) -> Vec<Attr> {
    let chars: Vec<char> = text.chars().collect();
    let mut attrs = Vec::new();
    let mut i = 0;
    let read_value = |i: &mut usize| -> String {
        let mut value = String::new();
        if let Some(&quote) = chars.get(*i).filter(|c| **c == '"' || **c == '\'') {
            *i += 1;
            while *i < chars.len() && chars[*i] != quote {
                value.push(chars[*i]);
                *i += 1;
            }
            *i += 1;
        } else {
            while *i < chars.len() && !chars[*i].is_whitespace() {
                value.push(chars[*i]);
                *i += 1;
            }
        }
        value
    };
    while i < chars.len() {
        if chars[i].is_whitespace() {
            i += 1;
            continue;
        }
        if chars[i] == '"' || chars[i] == '\'' {
            attrs.push(Attr {
                name: None,
                value: read_value(&mut i),
            });
            continue;
        }
        let mut word = String::new();
        while i < chars.len() && !chars[i].is_whitespace() && chars[i] != '=' {
            word.push(chars[i]);
            i += 1;
        }
        if chars.get(i) == Some(&'=') {
            i += 1;
            attrs.push(Attr {
                name: Some(word.to_ascii_uppercase()),
                value: read_value(&mut i),
            });
        } else {
            attrs.push(Attr {
                name: None,
                value: word,
            });
        }
    }
    attrs
}

/// Splits an element definition like `<FONT COLOR=Red><B>` into tags.
pub fn parse_definition(definition: &str) -> Vec<Tag> {
    let mut tags = Vec::new();
    let mut rest = definition;
    while let Some(start) = rest.find('<') {
        let Some(len) = rest[start..].find('>') else {
            break;
        };
        if let Some(Token::Open(tag)) = parse_tag(&rest[start + 1..start + len]) {
            tags.push(tag);
        }
        rest = &rest[start + len + 1..];
    }
    tags
}

/// Built-in entities: `&lt;`, `&#65;`, `&#x41;`…
pub fn standard_entity(name: &str) -> Option<String> {
    if let Some(number) = name.strip_prefix('#') {
        let code = match number.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16).ok()?,
            None => number.parse().ok()?,
        };
        return char::from_u32(code).map(String::from);
    }
    let text = match name.to_ascii_lowercase().as_str() {
        "lt" => "<",
        "gt" => ">",
        "amp" => "&",
        "quot" => "\"",
        "apos" => "'",
        "nbsp" => "\u{a0}",
        _ => return None,
    };
    Some(text.to_string())
}

/// `#RRGGBB` or an HTML color name.
pub fn parse_color(text: &str) -> Option<[u8; 3]> {
    let text = text.trim();
    if let Some(hex) = text.strip_prefix('#') {
        if hex.len() == 6 {
            let value = u32::from_str_radix(hex, 16).ok()?;
            return Some([(value >> 16) as u8, (value >> 8) as u8, value as u8]);
        }
        return None;
    }
    let rgb = match text.to_ascii_lowercase().as_str() {
        "black" => [0, 0, 0],
        "white" => [255, 255, 255],
        "red" => [255, 0, 0],
        "lime" => [0, 255, 0],
        "green" => [0, 128, 0],
        "blue" => [0, 0, 255],
        "yellow" => [255, 255, 0],
        "cyan" | "aqua" => [0, 255, 255],
        "magenta" | "fuchsia" => [255, 0, 255],
        "gray" | "grey" => [128, 128, 128],
        "silver" => [192, 192, 192],
        "maroon" => [128, 0, 0],
        "olive" => [128, 128, 0],
        "navy" => [0, 0, 128],
        "purple" => [128, 0, 128],
        "teal" => [0, 128, 128],
        "orange" => [255, 165, 0],
        "pink" => [255, 192, 203],
        "brown" => [165, 42, 42],
        "gold" => [255, 215, 0],
        "violet" => [238, 130, 238],
        "indigo" => [75, 0, 130],
        "darkred" => [139, 0, 0],
        "darkgreen" => [0, 100, 0],
        "darkblue" => [0, 0, 139],
        "darkcyan" => [0, 139, 139],
        "darkmagenta" => [139, 0, 139],
        "darkgray" | "darkgrey" => [169, 169, 169],
        "lightgray" | "lightgrey" => [211, 211, 211],
        "lightblue" => [173, 216, 230],
        "lightgreen" => [144, 238, 144],
        "lightyellow" => [255, 255, 224],
        "skyblue" => [135, 206, 235],
        "tan" => [210, 180, 140],
        "salmon" => [250, 128, 114],
        "khaki" => [240, 230, 140],
        "crimson" => [220, 20, 60],
        "coral" => [255, 127, 80],
        "turquoise" => [64, 224, 208],
        _ => return None,
    };
    Some(rgb)
}

/// Tags usable in OPEN mode; everything else needs SECURE mode.
pub fn is_open_tag(name: &str) -> bool {
    matches!(
        name,
        "B" | "BOLD"
            | "STRONG"
            | "I"
            | "ITALIC"
            | "EM"
            | "U"
            | "UNDERLINE"
            | "S"
            | "STRIKEOUT"
            | "C"
            | "COLOR"
            | "H"
            | "HIGH"
            | "FONT"
            | "BR"
            | "SBR"
            | "P"
            | "NOBR"
    )
}

/// Answer to `<VERSION>`.
pub fn version_reply(client: &str, version: &str) -> String {
    format!("\x1b[1z<VERSION MXP=1.0 CLIENT={client} VERSION={version}>")
}

/// Answer to `<SUPPORT>`.
pub fn supports_reply() -> String {
    "\x1b[1z<SUPPORTS +B +BOLD +STRONG +I +ITALIC +EM +U +UNDERLINE +S +STRIKEOUT +C +COLOR +H +HIGH +FONT +SEND +A +BR +SBR +ELEMENT +ENTITY +VERSION +SUPPORT>".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(inner: &str) -> Tag {
        match parse_tag(inner) {
            Some(Token::Open(tag)) => tag,
            other => panic!("expected open tag, got {other:?}"),
        }
    }

    #[test]
    fn parses_tags_and_attributes() {
        let tag = open(r#"send href="buy sword|look sword" hint='Buy|Look' prompt"#);
        assert_eq!(tag.name, "SEND");
        assert_eq!(tag.get("HREF"), Some("buy sword|look sword"));
        assert_eq!(tag.get("hint"), Some("Buy|Look"));
        assert!(tag.flag("PROMPT"));
        let tag = open("color red blue");
        assert_eq!(tag.get_or_positional("fore", 0), Some("red"));
        assert_eq!(tag.get_or_positional("back", 1), Some("blue"));
        let tag = open("C fore=#FF0000");
        assert_eq!(tag.get_or_positional("FORE", 0), Some("#FF0000"));
        assert_eq!(open("br/").name, "BR");
    }

    #[test]
    fn close_and_declarations() {
        assert_eq!(parse_tag("/send"), Some(Token::Close("SEND".into())));
        assert_eq!(parse_tag("!-- comment --"), Some(Token::Ignored));
        let Some(Token::Element(tag)) =
            parse_tag(r#"!ELEMENT RName '<FONT COLOR=Red><B>' FLAG="RoomName""#)
        else {
            panic!()
        };
        assert_eq!(tag.positional(0), Some("RName"));
        assert_eq!(tag.positional(1), Some("<FONT COLOR=Red><B>"));
        assert_eq!(tag.get("FLAG"), Some("RoomName"));
        assert!(matches!(parse_tag("!EN hp 100"), Some(Token::Entity(_))));
    }

    #[test]
    fn rejects_non_tags() {
        assert_eq!(parse_tag(""), None);
        assert_eq!(parse_tag(" 3 "), None);
        assert_eq!(parse_tag("a=b"), None);
        assert_eq!(parse_tag("hello!"), None);
    }

    #[test]
    fn definitions() {
        let tags = parse_definition("<FONT COLOR=Red><B>");
        assert_eq!(tags.len(), 2);
        assert_eq!(tags[0].name, "FONT");
        assert_eq!(tags[1].name, "B");
    }

    #[test]
    fn entities_and_colors() {
        assert_eq!(standard_entity("lt").as_deref(), Some("<"));
        assert_eq!(standard_entity("#65").as_deref(), Some("A"));
        assert_eq!(standard_entity("#x263A").as_deref(), Some("☺"));
        assert_eq!(standard_entity("bogus"), None);
        assert_eq!(parse_color("#102030"), Some([16, 32, 48]));
        assert_eq!(parse_color("Red"), Some([255, 0, 0]));
        assert_eq!(parse_color("nope"), None);
    }
}
