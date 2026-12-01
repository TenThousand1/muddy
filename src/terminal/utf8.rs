//! Incremental UTF-8 decoding.
//!
//! A multi-byte character can be split across two network reads. Decoding
//! each read on its own (as `String::from_utf8_lossy` would) turns both halves
//! into U+FFFD. [`Utf8Decoder`] holds back an incomplete trailing sequence
//! until the rest arrives.

/// Stateful UTF-8 decoder. Invalid bytes become U+FFFD.
#[derive(Debug, Default)]
pub struct Utf8Decoder {
    /// Start of a character whose remaining bytes have not arrived yet (≤ 3 bytes).
    pending: Vec<u8>,
}

impl Utf8Decoder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Decodes a chunk, keeping any incomplete character for the next call.
    pub fn decode(&mut self, input: &[u8]) -> String {
        self.decode_with_fallback(input, false)
    }

    /// Like [`decode`](Self::decode); with `latin1_fallback`, each byte that
    /// is not part of valid UTF-8 is read as a Latin-1 character instead of
    /// becoming U+FFFD.
    pub fn decode_with_fallback(&mut self, input: &[u8], latin1_fallback: bool) -> String {
        let mut bytes = std::mem::take(&mut self.pending);
        bytes.extend_from_slice(input);

        let mut out = String::with_capacity(bytes.len());
        let mut rest = bytes.as_slice();
        loop {
            match std::str::from_utf8(rest) {
                Ok(valid) => {
                    out.push_str(valid);
                    break;
                }
                Err(error) => {
                    let (valid, after) = rest.split_at(error.valid_up_to());
                    out.push_str(std::str::from_utf8(valid).expect("prefix is valid UTF-8"));
                    match error.error_len() {
                        Some(_) if latin1_fallback => {
                            out.push(char::from(after[0]));
                            rest = &after[1..];
                        }
                        Some(bad) => {
                            out.push(char::REPLACEMENT_CHARACTER);
                            rest = &after[bad..];
                        }
                        None => {
                            // Incomplete sequence at the end: wait for more bytes.
                            self.pending = after.to_vec();
                            break;
                        }
                    }
                }
            }
        }
        out
    }

    /// Ends the stream; an unfinished character becomes U+FFFD.
    pub fn finish(&mut self) -> String {
        self.finish_with_fallback(false)
    }

    /// Ends the stream; an unfinished character becomes U+FFFD, or its bytes
    /// are read as Latin-1 with `latin1_fallback`.
    pub fn finish_with_fallback(&mut self, latin1_fallback: bool) -> String {
        let pending = std::mem::take(&mut self.pending);
        if pending.is_empty() {
            String::new()
        } else if latin1_fallback {
            pending.into_iter().map(char::from).collect()
        } else {
            char::REPLACEMENT_CHARACTER.to_string()
        }
    }

    /// True when no partial character is buffered.
    pub fn is_idle(&self) -> bool {
        self.pending.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_passes_through() {
        assert_eq!(Utf8Decoder::new().decode(b"hello"), "hello");
    }

    #[test]
    fn character_split_across_reads() {
        let bytes = "é⚔🐉".as_bytes();
        for split in 0..=bytes.len() {
            let mut decoder = Utf8Decoder::new();
            let mut text = decoder.decode(&bytes[..split]);
            text += &decoder.decode(&bytes[split..]);
            assert_eq!(text, "é⚔🐉", "split at {split}");
            assert!(decoder.is_idle());
        }
    }

    #[test]
    fn byte_at_a_time() {
        let mut decoder = Utf8Decoder::new();
        let text: String = "Ünïcödé ⚔ 🐉"
            .as_bytes()
            .iter()
            .map(|byte| decoder.decode(&[*byte]))
            .collect();
        assert_eq!(text, "Ünïcödé ⚔ 🐉");
    }

    #[test]
    fn invalid_bytes_become_replacement() {
        let mut decoder = Utf8Decoder::new();
        assert_eq!(decoder.decode(b"a\xffb\xc3(c"), "a\u{FFFD}b\u{FFFD}(c");
    }

    #[test]
    fn unfinished_character_at_end_of_stream() {
        let mut decoder = Utf8Decoder::new();
        assert_eq!(decoder.decode(b"ok\xe2\x9a"), "ok");
        assert_eq!(decoder.finish(), "\u{FFFD}");
        assert_eq!(decoder.finish(), "");
    }
}
