//! GMCP (Generic MUD Communication Protocol), option 201.
//!
//! Payload format: `Package.SubPackage.Message <optional JSON>`.

use serde_json::Value;

/// One GMCP message.
#[derive(Debug, Clone, PartialEq)]
pub struct GmcpMessage {
    /// e.g. `Char.Vitals`. Case is kept as sent.
    pub package: String,
    /// The JSON body, `Value::Null` if there was none. A body that is not
    /// valid JSON is kept as `Value::String`.
    pub data: Value,
}

impl GmcpMessage {
    /// Parses a subnegotiation payload. Returns `None` for an empty one.
    pub fn parse(payload: &[u8]) -> Option<Self> {
        let text = String::from_utf8_lossy(payload);
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        let (package, body) = match text.find(char::is_whitespace) {
            Some(split) => (&text[..split], text[split..].trim()),
            None => (text, ""),
        };
        let data = if body.is_empty() {
            Value::Null
        } else {
            serde_json::from_str(body).unwrap_or_else(|_| Value::String(body.to_string()))
        };
        Some(Self {
            package: package.to_string(),
            data,
        })
    }

    /// The subnegotiation payload for this message.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = self.package.clone().into_bytes();
        if !self.data.is_null() {
            out.push(b' ');
            out.extend(self.data.to_string().into_bytes());
        }
        out
    }
}

/// `Core.Hello`, sent when GMCP is enabled.
pub fn hello(client: &str, version: &str) -> GmcpMessage {
    GmcpMessage {
        package: "Core.Hello".into(),
        data: serde_json::json!({ "client": client, "version": version }),
    }
}

/// `Core.Supports.Set`, announcing which packages we want.
pub fn supports_set(packages: &[&str]) -> GmcpMessage {
    GmcpMessage {
        package: "Core.Supports.Set".into(),
        data: Value::from(packages.to_vec()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_package_and_json() {
        let message = GmcpMessage::parse(br#"Char.Vitals {"hp":"100","maxhp":"120"}"#).unwrap();
        assert_eq!(message.package, "Char.Vitals");
        assert_eq!(message.data, json!({"hp": "100", "maxhp": "120"}));
    }

    #[test]
    fn parses_without_body_and_with_scalars() {
        assert_eq!(GmcpMessage::parse(b"Core.Ping").unwrap().data, Value::Null);
        assert_eq!(
            GmcpMessage::parse(b"Core.Goodbye \"bye\"").unwrap().data,
            json!("bye")
        );
        assert_eq!(
            GmcpMessage::parse(b"Char.Level 42").unwrap().data,
            json!(42)
        );
        assert!(GmcpMessage::parse(b"  ").is_none());
    }

    #[test]
    fn invalid_json_is_kept_as_text() {
        let message = GmcpMessage::parse(b"Comm.Channel {broken").unwrap();
        assert_eq!(message.data, json!("{broken"));
    }

    #[test]
    fn encodes_hello_and_supports() {
        let hello = String::from_utf8(hello("MUDforge", "0.4.0").encode()).unwrap();
        assert!(hello.starts_with("Core.Hello {"));
        assert!(hello.contains(r#""client":"MUDforge""#));
        assert_eq!(
            supports_set(&["Char 1", "Room 1"]).encode(),
            br#"Core.Supports.Set ["Char 1","Room 1"]"#
        );
        assert_eq!(
            GmcpMessage {
                package: "Core.Ping".into(),
                data: Value::Null
            }
            .encode(),
            b"Core.Ping"
        );
    }
}
