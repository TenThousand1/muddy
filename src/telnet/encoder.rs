//! Outgoing Telnet encoding.

use super::commands::{IAC, SB, SE};
use super::decoder::Verb;

/// Doubles every IAC byte so the data cannot be mistaken for a command.
pub fn escape_iac(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 2);
    for &byte in data {
        out.push(byte);
        if byte == IAC {
            out.push(IAC);
        }
    }
    out
}

/// Encodes one line of user input: IAC-escaped and terminated with CR LF.
///
/// Any CR or LF already in `line` is dropped; one call sends one line.
pub fn encode_line(line: &str) -> Vec<u8> {
    let cleaned: Vec<u8> = line
        .bytes()
        .filter(|&byte| byte != b'\r' && byte != b'\n')
        .collect();
    let mut out = escape_iac(&cleaned);
    out.extend_from_slice(b"\r\n");
    out
}

/// `IAC <command>`, for GA, NOP and similar.
pub fn command(command: u8) -> [u8; 2] {
    [IAC, command]
}

/// `IAC <verb> <option>`.
pub fn negotiation(verb: Verb, option: u8) -> [u8; 3] {
    [IAC, verb.to_byte(), option]
}

/// `IAC SB <option> <payload, IAC-escaped> IAC SE`.
pub fn subnegotiation(option: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = vec![IAC, SB, option];
    out.extend(escape_iac(payload));
    out.extend([IAC, SE]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::telnet::commands::{DO, GA, option};

    #[test]
    fn escapes_iac() {
        assert_eq!(escape_iac(&[1, IAC, 2]), vec![1, IAC, IAC, 2]);
        assert_eq!(escape_iac(&[IAC, IAC]), vec![IAC; 4]);
    }

    #[test]
    fn encodes_lines_with_crlf() {
        assert_eq!(encode_line("look"), b"look\r\n");
        assert_eq!(encode_line(""), b"\r\n");
        assert_eq!(encode_line("a\r\nb"), b"ab\r\n");
    }

    #[test]
    fn encodes_commands_and_negotiation() {
        assert_eq!(command(GA), [IAC, GA]);
        assert_eq!(negotiation(Verb::Do, option::ECHO), [IAC, DO, 1]);
    }

    #[test]
    fn subnegotiation_escapes_payload() {
        assert_eq!(
            subnegotiation(option::NAWS, &[0, 255, 0, 24]),
            vec![IAC, SB, option::NAWS, 0, IAC, IAC, 0, 24, IAC, SE]
        );
    }
}
