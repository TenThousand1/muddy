//! MSDP (MUD Server Data Protocol, option 69) and MSSP (MUD Server Status
//! Protocol, option 70). Both use the same VAR/VAL byte format; MSDP also has
//! nested tables and arrays.
//!
//! Values are converted to `serde_json::Value` (strings, arrays, objects) so
//! the UI can treat GMCP and MSDP data the same way.

use serde_json::{Map, Value};

pub const VAR: u8 = 1;
pub const VAL: u8 = 2;
pub const TABLE_OPEN: u8 = 3;
pub const TABLE_CLOSE: u8 = 4;
pub const ARRAY_OPEN: u8 = 5;
pub const ARRAY_CLOSE: u8 = 6;

/// Deepest table/array nesting accepted.
const MAX_DEPTH: usize = 32;

/// Parses an MSDP or MSSP payload into `variable → value`. A variable with
/// several `VAL`s becomes an array. Malformed input is parsed as far as
/// possible.
pub fn parse(payload: &[u8]) -> Map<String, Value> {
    let mut parser = Parser {
        bytes: payload,
        pos: 0,
    };
    parser.pairs(0, false)
}

struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    /// Reads plain bytes up to the next control code.
    fn text(&mut self) -> String {
        let start = self.pos;
        while self
            .peek()
            .is_some_and(|b| !(VAR..=ARRAY_CLOSE).contains(&b))
        {
            self.pos += 1;
        }
        String::from_utf8_lossy(&self.bytes[start..self.pos]).into_owned()
    }

    fn pairs(&mut self, depth: usize, in_table: bool) -> Map<String, Value> {
        let mut map = Map::new();
        while let Some(byte) = self.peek() {
            match byte {
                TABLE_CLOSE if in_table => {
                    self.pos += 1;
                    break;
                }
                VAR => {
                    self.pos += 1;
                    let name = self.text();
                    let mut values = Vec::new();
                    while self.peek() == Some(VAL) {
                        self.pos += 1;
                        values.push(self.value(depth));
                    }
                    let value = match values.len() {
                        0 => Value::String(String::new()),
                        1 => values.pop().expect("one value"),
                        _ => Value::Array(values),
                    };
                    map.insert(name, value);
                }
                // Stray bytes: skip.
                _ => self.pos += 1,
            }
        }
        map
    }

    fn value(&mut self, depth: usize) -> Value {
        match self.peek() {
            Some(TABLE_OPEN) if depth < MAX_DEPTH => {
                self.pos += 1;
                Value::Object(self.pairs(depth + 1, true))
            }
            Some(ARRAY_OPEN) if depth < MAX_DEPTH => {
                self.pos += 1;
                let mut items = Vec::new();
                while let Some(byte) = self.peek() {
                    match byte {
                        ARRAY_CLOSE => {
                            self.pos += 1;
                            break;
                        }
                        VAL => {
                            self.pos += 1;
                            items.push(self.value(depth + 1));
                        }
                        VAR | TABLE_CLOSE => break,
                        _ => self.pos += 1,
                    }
                }
                Value::Array(items)
            }
            _ => Value::String(self.text()),
        }
    }
}

/// Encodes `VAR name VAL v1 VAL v2 …`, e.g. a `REPORT` or `LIST` command.
pub fn encode_command(variable: &str, values: &[&str]) -> Vec<u8> {
    let mut out = vec![VAR];
    out.extend(variable.bytes());
    for value in values {
        out.push(VAL);
        out.extend(value.bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn bytes(parts: &[&[u8]]) -> Vec<u8> {
        parts.concat()
    }

    #[test]
    fn simple_variables() {
        let payload = bytes(&[
            &[VAR],
            b"HEALTH",
            &[VAL],
            b"100",
            &[VAR],
            b"NAME",
            &[VAL],
            b"Bob",
        ]);
        assert_eq!(
            Value::Object(parse(&payload)),
            json!({"HEALTH": "100", "NAME": "Bob"})
        );
    }

    #[test]
    fn arrays_and_tables() {
        let payload = bytes(&[
            &[VAR],
            b"REPORTABLE_VARIABLES",
            &[VAL, ARRAY_OPEN, VAL],
            b"HEALTH",
            &[VAL],
            b"MANA",
            &[ARRAY_CLOSE, VAR],
            b"ROOM",
            &[VAL, TABLE_OPEN, VAR],
            b"NAME",
            &[VAL],
            b"Square",
            &[VAR],
            b"EXITS",
            &[VAL, TABLE_OPEN, VAR],
            b"n",
            &[VAL],
            b"42",
            &[TABLE_CLOSE, TABLE_CLOSE],
        ]);
        assert_eq!(
            Value::Object(parse(&payload)),
            json!({
                "REPORTABLE_VARIABLES": ["HEALTH", "MANA"],
                "ROOM": {"NAME": "Square", "EXITS": {"n": "42"}},
            })
        );
    }

    #[test]
    fn mssp_style_repeated_values() {
        let payload = bytes(&[
            &[VAR],
            b"NAME",
            &[VAL],
            b"Forge",
            &[VAR],
            b"PORT",
            &[VAL],
            b"23",
            &[VAL],
            b"4000",
        ]);
        assert_eq!(
            Value::Object(parse(&payload)),
            json!({"NAME": "Forge", "PORT": ["23", "4000"]})
        );
    }

    #[test]
    fn malformed_input_does_not_panic() {
        for payload in [
            vec![VAL, VAL, TABLE_CLOSE],
            vec![VAR],
            vec![VAR, b'X', VAL, TABLE_OPEN, VAR, b'Y'],
            vec![VAR, b'X', VAL, ARRAY_OPEN, VAL, ARRAY_OPEN],
            [vec![VAR, b'D', VAL], vec![TABLE_OPEN; 100]].concat(),
        ] {
            let _ = parse(&payload);
        }
        assert_eq!(Value::Object(parse(&[VAR, b'X'])), json!({"X": ""}));
    }

    #[test]
    fn encodes_commands() {
        assert_eq!(
            encode_command("REPORT", &["HEALTH", "MANA"]),
            bytes(&[&[VAR], b"REPORT", &[VAL], b"HEALTH", &[VAL], b"MANA"])
        );
    }
}
