//! Character encodings for server text.
//!
//! Most MUDs send UTF-8 today, but many older ones send Latin-1 (accented
//! letters as single bytes) or CP437 (DOS box-drawing characters).
//! [`Encoding::Auto`] decodes UTF-8 and falls back to Latin-1 for bytes that
//! are not valid UTF-8, which handles both without configuration.

use super::utf8::Utf8Decoder;

#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum Encoding {
    /// UTF-8, with invalid bytes read as Latin-1.
    #[default]
    Auto,
    /// Strict UTF-8; invalid bytes become U+FFFD.
    Utf8,
    /// ISO-8859-1.
    Latin1,
    /// IBM code page 437 (DOS), for ANSI art.
    Cp437,
}

impl Encoding {
    pub const ALL: [Encoding; 4] = [Self::Auto, Self::Utf8, Self::Latin1, Self::Cp437];

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto (UTF-8, Latin-1 fallback)",
            Self::Utf8 => "UTF-8",
            Self::Latin1 => "Latin-1 (ISO-8859-1)",
            Self::Cp437 => "CP437 (DOS)",
        }
    }

    /// Maps a CHARSET name agreed with the server.
    pub fn from_charset(name: &str) -> Option<Self> {
        let name = name.to_ascii_uppercase().replace('_', "-");
        match name.as_str() {
            "UTF-8" | "UTF8" => Some(Self::Utf8),
            "ISO-8859-1" | "LATIN1" | "LATIN-1" => Some(Self::Latin1),
            "US-ASCII" | "ASCII" => Some(Self::Auto),
            "CP437" | "IBM437" => Some(Self::Cp437),
            _ => None,
        }
    }
}

/// CP437 characters for bytes 0x80–0xFF.
const CP437_HIGH: &str = "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}";

fn cp437(byte: u8) -> char {
    if byte < 0x80 {
        char::from(byte)
    } else {
        CP437_HIGH
            .chars()
            .nth(usize::from(byte - 0x80))
            .unwrap_or(char::REPLACEMENT_CHARACTER)
    }
}

/// Stateful decoder for the selected [`Encoding`].
#[derive(Debug, Default)]
pub struct TextDecoder {
    encoding: Encoding,
    utf8: Utf8Decoder,
}

impl TextDecoder {
    pub fn new(encoding: Encoding) -> Self {
        Self {
            encoding,
            utf8: Utf8Decoder::new(),
        }
    }

    pub fn encoding(&self) -> Encoding {
        self.encoding
    }

    /// Changes encoding; a partial UTF-8 character is flushed first and
    /// returned.
    pub fn set_encoding(&mut self, encoding: Encoding) -> String {
        let rest = self.finish();
        self.encoding = encoding;
        rest
    }

    pub fn decode(&mut self, bytes: &[u8]) -> String {
        match self.encoding {
            Encoding::Auto => self.utf8.decode_with_fallback(bytes, true),
            Encoding::Utf8 => self.utf8.decode_with_fallback(bytes, false),
            Encoding::Latin1 => bytes.iter().map(|&b| char::from(b)).collect(),
            Encoding::Cp437 => bytes.iter().map(|&b| cp437(b)).collect(),
        }
    }

    /// Flushes a partial UTF-8 character (e.g. at a prompt or disconnect).
    pub fn finish(&mut self) -> String {
        self.utf8
            .finish_with_fallback(self.encoding == Encoding::Auto)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cp437_table_is_complete() {
        assert_eq!(CP437_HIGH.chars().count(), 128);
        assert_eq!(cp437(0x80), 'Ç');
        assert_eq!(cp437(0xC4), '─');
        assert_eq!(cp437(0xDB), '█');
        assert_eq!(cp437(0xFE), '■');
        assert_eq!(cp437(b'A'), 'A');
    }

    #[test]
    fn auto_reads_utf8_and_latin1() {
        let mut d = TextDecoder::new(Encoding::Auto);
        assert_eq!(d.decode("café ⚔".as_bytes()), "café ⚔");
        assert_eq!(d.decode(b"caf\xe9 au lait\n"), "café au lait\n");
        assert_eq!(d.decode(b"\xa9 2024"), "© 2024");
    }

    #[test]
    fn auto_waits_for_split_utf8_but_flushes_at_finish() {
        let mut d = TextDecoder::new(Encoding::Auto);
        assert_eq!(d.decode(b"Caf\xc3"), "Caf");
        assert_eq!(d.decode(b"\xa9!"), "é!");
        // A Latin-1 byte at the very end is resolved by the next chunk...
        assert_eq!(d.decode(b"Caf\xe9"), "Caf");
        assert_eq!(d.decode(b"> "), "é> ");
        // ...or by finish() at a prompt.
        assert_eq!(d.decode(b"Caf\xe9"), "Caf");
        assert_eq!(d.finish(), "é");
    }

    #[test]
    fn strict_utf8_uses_replacement() {
        let mut d = TextDecoder::new(Encoding::Utf8);
        assert_eq!(d.decode(b"caf\xe9!"), "caf\u{FFFD}!");
    }

    #[test]
    fn latin1_and_cp437() {
        assert_eq!(TextDecoder::new(Encoding::Latin1).decode(b"\xe9\xff"), "éÿ");
        assert_eq!(
            TextDecoder::new(Encoding::Cp437).decode(b"\xc9\xcd\xbb"),
            "╔═╗"
        );
    }

    #[test]
    fn charset_names() {
        assert_eq!(Encoding::from_charset("utf-8"), Some(Encoding::Utf8));
        assert_eq!(Encoding::from_charset("ISO_8859-1"), Some(Encoding::Latin1));
        assert_eq!(Encoding::from_charset("KOI8-R"), None);
    }
}
