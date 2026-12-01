//! Incremental Telnet decoder.
//!
//! [`TelnetDecoder`] turns an arbitrary stream of byte chunks into
//! [`TelnetEvent`]s. It keeps its state between calls, so a command split
//! across TCP reads (or several commands in one read) decodes the same way as
//! if the bytes had arrived all at once.
//!
//! The decoder only parses. It never decides how to answer a negotiation;
//! that is the job of [`crate::telnet::Negotiator`].

use super::commands::{DO, DONT, IAC, SB, SE, WILL, WONT};

/// Largest subnegotiation payload kept in memory. Anything longer is
/// discarded (GMCP/MSDP payloads are normally far smaller).
pub const MAX_SUBNEGOTIATION_LEN: usize = 256 * 1024;

/// The four negotiation verbs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Verb {
    Will,
    Wont,
    Do,
    Dont,
}

impl Verb {
    pub fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            WILL => Some(Self::Will),
            WONT => Some(Self::Wont),
            DO => Some(Self::Do),
            DONT => Some(Self::Dont),
            _ => None,
        }
    }

    pub fn to_byte(self) -> u8 {
        match self {
            Self::Will => WILL,
            Self::Wont => WONT,
            Self::Do => DO,
            Self::Dont => DONT,
        }
    }
}

/// One decoded unit of the Telnet stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TelnetEvent {
    /// Application data with Telnet escaping removed.
    Data(Vec<u8>),
    /// A two-byte command such as GA, EOR or NOP (the byte after IAC).
    /// Unknown command bytes are reported here too and can be ignored.
    Command(u8),
    /// `IAC <verb> <option>`.
    Negotiate(Verb, u8),
    /// `IAC SB <option> <data…> IAC SE`, with `IAC IAC` in `data` unescaped.
    Subnegotiation { option: u8, data: Vec<u8> },
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum State {
    /// Plain data.
    #[default]
    Data,
    /// Saw IAC; next byte is a command.
    Iac,
    /// Saw IAC WILL/WONT/DO/DONT; next byte is the option.
    Negotiate(Verb),
    /// Saw IAC SB; next byte is the option.
    SubnegotiationOption,
    /// Inside a subnegotiation payload.
    Subnegotiation,
    /// Saw IAC inside a subnegotiation payload.
    SubnegotiationIac,
}

/// Stateful, incremental Telnet decoder. See the module docs.
#[derive(Debug, Default)]
pub struct TelnetDecoder {
    state: State,
    /// Data collected during the current `decode` call.
    data: Vec<u8>,
    sb_option: u8,
    sb_data: Vec<u8>,
    sb_overflowed: bool,
    /// Previous data byte was CR (for RFC 854 "CR NUL" handling).
    last_was_cr: bool,
}

impl TelnetDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Decodes one chunk of bytes, returning events in stream order.
    ///
    /// Consecutive data bytes are merged into a single [`TelnetEvent::Data`].
    /// Data is never held back between calls, but a partial command is.
    pub fn decode(&mut self, input: &[u8]) -> Vec<TelnetEvent> {
        self.decode_until(input, None).0
    }

    /// Like [`decode`](Self::decode), but stops right after a complete
    /// `IAC SB <stop_after> … IAC SE`. Returns the events and how many input
    /// bytes were consumed.
    ///
    /// MCCP needs this: every byte after the compression-start
    /// subnegotiation is zlib data, not Telnet.
    pub fn decode_until(
        &mut self,
        input: &[u8],
        stop_after: Option<u8>,
    ) -> (Vec<TelnetEvent>, usize) {
        let mut events = Vec::new();
        for (index, &byte) in input.iter().enumerate() {
            let before = events.len();
            self.step(byte, &mut events);
            let stop = stop_after.is_some_and(|stop| {
                events.len() > before
                    && matches!(events.last(), Some(TelnetEvent::Subnegotiation { option, .. }) if *option == stop)
            });
            if stop {
                self.flush_data(&mut events);
                return (events, index + 1);
            }
        }
        self.flush_data(&mut events);
        (events, input.len())
    }

    /// True when the decoder is between commands (no partial sequence buffered).
    pub fn is_idle(&self) -> bool {
        self.state == State::Data
    }

    fn step(&mut self, byte: u8, events: &mut Vec<TelnetEvent>) {
        self.state = match self.state {
            State::Data if byte == IAC => State::Iac,
            State::Data => {
                self.push_data(byte);
                State::Data
            }
            State::Iac => self.after_iac(byte, events),
            State::Negotiate(verb) => {
                self.flush_data(events);
                events.push(TelnetEvent::Negotiate(verb, byte));
                State::Data
            }
            State::SubnegotiationOption => {
                self.sb_option = byte;
                self.sb_data.clear();
                self.sb_overflowed = false;
                State::Subnegotiation
            }
            State::Subnegotiation if byte == IAC => State::SubnegotiationIac,
            State::Subnegotiation => {
                self.push_subnegotiation(byte);
                State::Subnegotiation
            }
            State::SubnegotiationIac => match byte {
                SE => {
                    self.finish_subnegotiation(events);
                    State::Data
                }
                IAC => {
                    self.push_subnegotiation(IAC);
                    State::Subnegotiation
                }
                other => {
                    // Protocol error: IAC followed by something other than SE
                    // or IAC inside SB. Abandon the subnegotiation and treat
                    // the byte as a fresh command, so a following
                    // negotiation is not lost.
                    tracing::warn!(
                        option = self.sb_option,
                        byte = other,
                        "malformed Telnet subnegotiation discarded"
                    );
                    self.sb_data.clear();
                    self.after_iac(other, events)
                }
            },
        };
    }

    fn after_iac(&mut self, byte: u8, events: &mut Vec<TelnetEvent>) -> State {
        match byte {
            IAC => {
                self.push_data(IAC);
                State::Data
            }
            SB => State::SubnegotiationOption,
            WILL | WONT | DO | DONT => {
                State::Negotiate(Verb::from_byte(byte).expect("byte is a verb"))
            }
            command => {
                self.flush_data(events);
                events.push(TelnetEvent::Command(command));
                State::Data
            }
        }
    }

    fn push_data(&mut self, byte: u8) {
        // RFC 854: "CR NUL" means a bare carriage return; drop the NUL.
        if !(byte == 0 && self.last_was_cr) {
            self.data.push(byte);
        }
        self.last_was_cr = byte == b'\r';
    }

    fn flush_data(&mut self, events: &mut Vec<TelnetEvent>) {
        if !self.data.is_empty() {
            events.push(TelnetEvent::Data(std::mem::take(&mut self.data)));
        }
    }

    fn push_subnegotiation(&mut self, byte: u8) {
        if self.sb_data.len() < MAX_SUBNEGOTIATION_LEN {
            self.sb_data.push(byte);
        } else {
            self.sb_overflowed = true;
        }
    }

    fn finish_subnegotiation(&mut self, events: &mut Vec<TelnetEvent>) {
        let data = std::mem::take(&mut self.sb_data);
        if self.sb_overflowed {
            tracing::warn!(
                option = self.sb_option,
                limit = MAX_SUBNEGOTIATION_LEN,
                "oversized Telnet subnegotiation discarded"
            );
            self.sb_overflowed = false;
            return;
        }
        self.flush_data(events);
        events.push(TelnetEvent::Subnegotiation {
            option: self.sb_option,
            data,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::telnet::commands::{GA, NOP, option};

    fn decode(input: &[u8]) -> Vec<TelnetEvent> {
        TelnetDecoder::new().decode(input)
    }

    #[test]
    fn passes_plain_text() {
        assert_eq!(
            decode(b"hello\r\n"),
            vec![TelnetEvent::Data(b"hello\r\n".to_vec())]
        );
    }

    #[test]
    fn empty_input_produces_nothing() {
        assert!(decode(b"").is_empty());
    }

    #[test]
    fn unescapes_iac_iac() {
        assert_eq!(
            decode(&[b'a', IAC, IAC, b'b']),
            vec![TelnetEvent::Data(vec![b'a', IAC, b'b'])]
        );
    }

    #[test]
    fn decodes_every_verb() {
        for (byte, verb) in [
            (WILL, Verb::Will),
            (WONT, Verb::Wont),
            (DO, Verb::Do),
            (DONT, Verb::Dont),
        ] {
            assert_eq!(
                decode(&[IAC, byte, option::ECHO]),
                vec![TelnetEvent::Negotiate(verb, option::ECHO)]
            );
            assert_eq!(Verb::from_byte(byte), Some(verb));
            assert_eq!(verb.to_byte(), byte);
        }
    }

    #[test]
    fn decodes_simple_commands_between_data() {
        assert_eq!(
            decode(b"prompt>\xff\xf9more"),
            vec![
                TelnetEvent::Data(b"prompt>".to_vec()),
                TelnetEvent::Command(GA),
                TelnetEvent::Data(b"more".to_vec()),
            ]
        );
        assert_eq!(decode(&[IAC, NOP]), vec![TelnetEvent::Command(NOP)]);
    }

    #[test]
    fn stray_se_is_reported_as_command() {
        assert_eq!(decode(&[IAC, SE]), vec![TelnetEvent::Command(SE)]);
    }

    #[test]
    fn decodes_subnegotiation_with_escaped_iac() {
        assert_eq!(
            decode(&[IAC, SB, option::GMCP, b'x', IAC, IAC, b'y', IAC, SE]),
            vec![TelnetEvent::Subnegotiation {
                option: option::GMCP,
                data: vec![b'x', IAC, b'y'],
            }]
        );
    }

    #[test]
    fn empty_subnegotiation() {
        assert_eq!(
            decode(&[IAC, SB, option::TTYPE, IAC, SE]),
            vec![TelnetEvent::Subnegotiation {
                option: option::TTYPE,
                data: vec![],
            }]
        );
    }

    #[test]
    fn incomplete_subnegotiation_is_held_until_finished() {
        let mut decoder = TelnetDecoder::new();
        assert!(
            decoder
                .decode(&[IAC, SB, option::GMCP, b'a', b'b'])
                .is_empty()
        );
        assert!(!decoder.is_idle());
        assert!(decoder.decode(&[b'c', IAC]).is_empty());
        assert_eq!(
            decoder.decode(&[SE, b'!']),
            vec![
                TelnetEvent::Subnegotiation {
                    option: option::GMCP,
                    data: b"abc".to_vec(),
                },
                TelnetEvent::Data(b"!".to_vec()),
            ]
        );
        assert!(decoder.is_idle());
    }

    #[test]
    fn malformed_subnegotiation_recovers_following_command() {
        // IAC WILL inside SB: the SB is dropped, the WILL is kept.
        assert_eq!(
            decode(&[IAC, SB, option::GMCP, b'a', IAC, WILL, option::ECHO, b'z']),
            vec![
                TelnetEvent::Negotiate(Verb::Will, option::ECHO),
                TelnetEvent::Data(b"z".to_vec()),
            ]
        );
    }

    #[test]
    fn oversized_subnegotiation_is_discarded() {
        let mut input = vec![IAC, SB, option::GMCP];
        input.extend(std::iter::repeat_n(b'x', MAX_SUBNEGOTIATION_LEN + 10));
        input.extend([IAC, SE, b'o', b'k']);
        assert_eq!(decode(&input), vec![TelnetEvent::Data(b"ok".to_vec())]);
    }

    #[test]
    fn cr_nul_becomes_bare_cr() {
        assert_eq!(
            decode(b"a\r\0b\0c"),
            vec![TelnetEvent::Data(b"a\rb\0c".to_vec())]
        );
    }

    #[test]
    fn cr_nul_split_across_reads() {
        let mut decoder = TelnetDecoder::new();
        assert_eq!(
            decoder.decode(b"a\r"),
            vec![TelnetEvent::Data(b"a\r".to_vec())]
        );
        assert_eq!(
            decoder.decode(b"\0b"),
            vec![TelnetEvent::Data(b"b".to_vec())]
        );
    }

    #[test]
    fn decode_until_stops_after_requested_subnegotiation() {
        let mut decoder = TelnetDecoder::new();
        let input = [b'a', IAC, SB, option::MCCP2, IAC, SE, 0x78, 0x9c, IAC];
        let (events, consumed) = decoder.decode_until(&input, Some(option::MCCP2));
        assert_eq!(consumed, 6);
        assert_eq!(
            events,
            vec![
                TelnetEvent::Data(b"a".to_vec()),
                TelnetEvent::Subnegotiation {
                    option: option::MCCP2,
                    data: vec![],
                },
            ]
        );
        assert!(decoder.is_idle());
        // Other subnegotiations do not stop decoding.
        let input = [IAC, SB, option::GMCP, IAC, SE, b'z'];
        let (_, consumed) = TelnetDecoder::new().decode_until(&input, Some(option::MCCP2));
        assert_eq!(consumed, input.len());
    }

    #[test]
    fn multiple_commands_in_one_read() {
        assert_eq!(
            decode(&[
                IAC,
                WILL,
                option::ECHO,
                IAC,
                DO,
                option::TTYPE,
                IAC,
                SB,
                option::TTYPE,
                1,
                IAC,
                SE,
                b'h',
                b'i',
                IAC,
                GA,
            ]),
            vec![
                TelnetEvent::Negotiate(Verb::Will, option::ECHO),
                TelnetEvent::Negotiate(Verb::Do, option::TTYPE),
                TelnetEvent::Subnegotiation {
                    option: option::TTYPE,
                    data: vec![1],
                },
                TelnetEvent::Data(b"hi".to_vec()),
                TelnetEvent::Command(GA),
            ]
        );
    }
}
