//! CHARSET (RFC 2066), option 42: agreeing on a character encoding.

pub const REQUEST: u8 = 1;
pub const ACCEPTED: u8 = 2;
pub const REJECTED: u8 = 3;

/// Character sets we can display, most preferred first. Names are compared
/// case-insensitively.
pub const SUPPORTED: [&str; 6] = [
    "UTF-8",
    "UTF8",
    "ISO-8859-1",
    "ISO_8859-1",
    "LATIN1",
    "US-ASCII",
];

/// A parsed CHARSET subnegotiation from the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CharsetMessage {
    /// The server offers these character sets.
    Request(Vec<String>),
    /// The server accepted our request.
    Accepted(String),
    Rejected,
    /// Anything else (e.g. translation tables); ignored.
    Other,
}

impl CharsetMessage {
    pub fn parse(payload: &[u8]) -> Self {
        match payload.split_first() {
            Some((&REQUEST, rest)) => {
                // Optional "[TTABLE]" + version byte before the list.
                let rest = match rest.strip_prefix(b"[TTABLE]") {
                    Some(after) => after.get(1..).unwrap_or_default(),
                    None => rest,
                };
                let Some((&separator, list)) = rest.split_first() else {
                    return Self::Request(Vec::new());
                };
                Self::Request(
                    list.split(|&b| b == separator)
                        .filter(|name| !name.is_empty())
                        .map(|name| String::from_utf8_lossy(name).trim().to_string())
                        .collect(),
                )
            }
            Some((&ACCEPTED, name)) => {
                Self::Accepted(String::from_utf8_lossy(name).trim().to_string())
            }
            Some((&REJECTED, _)) => Self::Rejected,
            _ => Self::Other,
        }
    }
}

/// Picks the best offered character set we support.
pub fn choose(offered: &[String]) -> Option<String> {
    SUPPORTED.iter().find_map(|wanted| {
        offered
            .iter()
            .find(|name| name.eq_ignore_ascii_case(wanted))
            .cloned()
    })
}

/// `ACCEPTED <name>` payload.
pub fn accepted(name: &str) -> Vec<u8> {
    let mut out = vec![ACCEPTED];
    out.extend(name.bytes());
    out
}

/// `REJECTED` payload.
pub fn rejected() -> Vec<u8> {
    vec![REJECTED]
}

/// `REQUEST ;UTF-8;ISO-8859-1` payload, for when we ask first.
pub fn request() -> Vec<u8> {
    let mut out = vec![REQUEST];
    out.extend(b";UTF-8;ISO-8859-1");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_request_lists() {
        assert_eq!(
            CharsetMessage::parse(b"\x01;UTF-8;ISO-8859-1"),
            CharsetMessage::Request(vec!["UTF-8".into(), "ISO-8859-1".into()])
        );
        assert_eq!(
            CharsetMessage::parse(b"\x01 utf-8 ascii"),
            CharsetMessage::Request(vec!["utf-8".into(), "ascii".into()])
        );
        assert_eq!(
            CharsetMessage::parse(b"\x01[TTABLE]\x01;LATIN1"),
            CharsetMessage::Request(vec!["LATIN1".into()])
        );
        assert_eq!(
            CharsetMessage::parse(b"\x02UTF-8"),
            CharsetMessage::Accepted("UTF-8".into())
        );
        assert_eq!(CharsetMessage::parse(b"\x03"), CharsetMessage::Rejected);
        assert_eq!(CharsetMessage::parse(b""), CharsetMessage::Other);
    }

    #[test]
    fn chooses_preferred_supported_charset() {
        let offered = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        assert_eq!(
            choose(&offered(&["ISO-8859-1", "utf-8"])),
            Some("utf-8".into())
        );
        assert_eq!(
            choose(&offered(&["KOI8-R", "latin1"])),
            Some("latin1".into())
        );
        assert_eq!(choose(&offered(&["KOI8-R"])), None);
    }
}
