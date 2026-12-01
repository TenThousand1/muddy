//! Incremental Telnet byte-stream decoder.
//!
//! This first version removes IAC negotiation sequences and rejects options
//! conservatively. It deliberately does not yet implement MUD extensions.

const IAC: u8 = 255;
const DONT: u8 = 254;
const DO: u8 = 253;
const WONT: u8 = 252;
const WILL: u8 = 251;
const SB: u8 = 250;
const SE: u8 = 240;

#[derive(Debug, Default, Clone, Copy)]
enum State {
    #[default]
    Data,
    Iac,
    Option(u8),
    Subnegotiation,
    SubnegotiationIac,
}

#[derive(Debug, Default)]
pub struct TelnetDecoder {
    state: State,
}

impl TelnetDecoder {
    /// Returns printable/application bytes and any Telnet negotiation replies.
    pub fn process(&mut self, input: &[u8]) -> (Vec<u8>, Vec<Vec<u8>>) {
        let mut data = Vec::with_capacity(input.len());
        let mut replies = Vec::new();

        for &byte in input {
            self.state = match self.state {
                State::Data if byte == IAC => State::Iac,
                State::Data => {
                    data.push(byte);
                    State::Data
                }
                State::Iac => match byte {
                    IAC => {
                        data.push(IAC);
                        State::Data
                    }
                    WILL | WONT | DO | DONT => State::Option(byte),
                    SB => State::Subnegotiation,
                    _ => State::Data, // Other one-byte Telnet commands.
                },
                State::Option(command) => {
                    // Refuse all options until explicit support is implemented.
                    match command {
                        WILL => replies.push(vec![IAC, DONT, byte]),
                        DO => replies.push(vec![IAC, WONT, byte]),
                        WONT | DONT => {}
                        _ => {}
                    }
                    State::Data
                }
                State::Subnegotiation if byte == IAC => State::SubnegotiationIac,
                State::Subnegotiation => State::Subnegotiation,
                State::SubnegotiationIac if byte == SE => State::Data,
                State::SubnegotiationIac if byte == IAC => State::Subnegotiation,
                State::SubnegotiationIac => State::Subnegotiation,
            };
        }
        (data, replies)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passes_plain_text() {
        let mut decoder = TelnetDecoder::default();
        let (data, replies) = decoder.process(b"hello\r\n");
        assert_eq!(data, b"hello\r\n");
        assert!(replies.is_empty());
    }

    #[test]
    fn refuses_server_option_request() {
        let mut decoder = TelnetDecoder::default();
        let (data, replies) = decoder.process(&[IAC, WILL, 1]);
        assert!(data.is_empty());
        assert_eq!(replies, vec![vec![IAC, DONT, 1]]);
    }

    #[test]
    fn handles_escaped_iac() {
        let mut decoder = TelnetDecoder::default();
        let (data, _) = decoder.process(&[b'a', IAC, IAC, b'b']);
        assert_eq!(data, vec![b'a', IAC, b'b']);
    }
}
