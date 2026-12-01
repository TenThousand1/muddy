//! Telnet session: decoder + negotiator + the options the client supports.
//!
//! [`TelnetSession`] is pure protocol logic with no I/O. Feed it bytes from
//! the server with [`TelnetSession::receive`], and send whatever
//! [`TelnetSession::take_output`] returns. This keeps it fully unit-testable
//! and independent of Tokio and the GUI.
//!
//! Supported options:
//!
//! | Option | Side   | Behavior |
//! |--------|--------|----------|
//! | ECHO   | remote | server echoes; the UI should hide typed input |
//! | SGA    | both   | accepted, no behavior change |
//! | EOR    | remote | `IAC EOR` marks a prompt |
//! | TTYPE  | local  | answers SEND with MTTS cycling |
//! | NAWS   | local  | reports the output window size |
//!
//! Everything else is refused. Subnegotiations for other options are passed
//! through as [`SessionEvent::Subnegotiation`] for future protocol modules.

use super::commands::{EOR, GA, option, ttype};
use super::decoder::{TelnetDecoder, TelnetEvent};
use super::encoder;
use super::negotiation::{Negotiator, OptionChange, OptionPolicy, Side};

/// Client-side settings that affect negotiation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelnetConfig {
    /// Names sent in turn for TERMINAL-TYPE, following the MUD Terminal Type
    /// Standard: client name, terminal type, then `MTTS <bitvector>`.
    pub terminal_types: Vec<String>,
    /// Initial window size (columns, rows) reported through NAWS.
    pub window_size: (u16, u16),
}

impl Default for TelnetConfig {
    fn default() -> Self {
        Self {
            // MTTS 9 = ANSI (1) + UTF-8 (8).
            terminal_types: vec!["MUDFORGE".into(), "ANSI".into(), "MTTS 9".into()],
            window_size: (80, 24),
        }
    }
}

/// Something the rest of the client needs to know about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionEvent {
    /// Text/data bytes from the server (not yet UTF-8 or ANSI decoded).
    Data(Vec<u8>),
    /// The server marked the end of a prompt (GA or EOR).
    Prompt,
    /// Server-side echo turned on (`true`) or off. While on, the client
    /// should not echo typed input locally; this is how password prompts work.
    RemoteEcho(bool),
    /// Any option side enabled or disabled (for diagnostics).
    OptionChanged(OptionChange),
    /// A subnegotiation for an option this module does not handle itself.
    Subnegotiation { option: u8, data: Vec<u8> },
}

/// Protocol state for one connection. See the module docs.
#[derive(Debug)]
pub struct TelnetSession {
    decoder: TelnetDecoder,
    negotiator: Negotiator,
    terminal_types: Vec<String>,
    ttype_index: usize,
    ttype_repeated: bool,
    window_size: (u16, u16),
    output: Vec<u8>,
}

impl Default for TelnetSession {
    fn default() -> Self {
        Self::new(TelnetConfig::default())
    }
}

impl TelnetSession {
    pub fn new(config: TelnetConfig) -> Self {
        let mut negotiator = Negotiator::new();
        let remote_only = OptionPolicy {
            local: false,
            remote: true,
        };
        let local_only = OptionPolicy {
            local: true,
            remote: false,
        };
        negotiator.set_policy(option::ECHO, remote_only);
        negotiator.set_policy(option::EOR, remote_only);
        negotiator.set_policy(
            option::SGA,
            OptionPolicy {
                local: true,
                remote: true,
            },
        );
        negotiator.set_policy(option::TTYPE, local_only);
        negotiator.set_policy(option::NAWS, local_only);

        let mut terminal_types = config.terminal_types;
        if terminal_types.is_empty() {
            terminal_types.push("UNKNOWN".into());
        }
        Self {
            decoder: TelnetDecoder::new(),
            negotiator,
            terminal_types,
            ttype_index: 0,
            ttype_repeated: false,
            window_size: config.window_size,
            output: Vec::new(),
        }
    }

    /// Processes bytes from the server. Replies are queued for
    /// [`take_output`](Self::take_output).
    pub fn receive(&mut self, input: &[u8]) -> Vec<SessionEvent> {
        let mut events = Vec::new();
        for event in self.decoder.decode(input) {
            match event {
                TelnetEvent::Data(data) => match events.last_mut() {
                    Some(SessionEvent::Data(previous)) => previous.extend(data),
                    _ => events.push(SessionEvent::Data(data)),
                },
                TelnetEvent::Command(GA | EOR) => events.push(SessionEvent::Prompt),
                TelnetEvent::Command(_) => {}
                TelnetEvent::Negotiate(verb, option) => {
                    let result = self.negotiator.receive(verb, option);
                    if let Some(reply) = result.reply {
                        self.output.extend_from_slice(&reply);
                    }
                    if let Some(change) = result.change {
                        self.apply_change(change, &mut events);
                    }
                }
                TelnetEvent::Subnegotiation { option, data } => {
                    self.handle_subnegotiation(option, data, &mut events);
                }
            }
        }
        events
    }

    /// Takes all bytes queued for the server.
    pub fn take_output(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.output)
    }

    /// Queues one line of user input.
    pub fn send_line(&mut self, line: &str) {
        self.output.extend(encoder::encode_line(line));
    }

    /// Updates the window size, sending NAWS if it changed and NAWS is on.
    pub fn set_window_size(&mut self, columns: u16, rows: u16) {
        if self.window_size == (columns, rows) {
            return;
        }
        self.window_size = (columns, rows);
        if self.negotiator.is_enabled(Side::Local, option::NAWS) {
            self.send_naws();
        }
    }

    pub fn window_size(&self) -> (u16, u16) {
        self.window_size
    }

    /// True while the server is echoing our input.
    pub fn remote_echo(&self) -> bool {
        self.negotiator.is_enabled(Side::Remote, option::ECHO)
    }

    pub fn is_enabled(&self, side: Side, option: u8) -> bool {
        self.negotiator.is_enabled(side, option)
    }

    fn apply_change(&mut self, change: OptionChange, events: &mut Vec<SessionEvent>) {
        tracing::debug!(
            option = %super::commands::option_name(change.option),
            side = ?change.side,
            enabled = change.enabled,
            "Telnet option changed"
        );
        match (change.side, change.option) {
            (Side::Local, option::NAWS) if change.enabled => self.send_naws(),
            (Side::Local, option::TTYPE) => {
                self.ttype_index = 0;
                self.ttype_repeated = false;
            }
            (Side::Remote, option::ECHO) => events.push(SessionEvent::RemoteEcho(change.enabled)),
            _ => {}
        }
        events.push(SessionEvent::OptionChanged(change));
    }

    fn handle_subnegotiation(&mut self, option: u8, data: Vec<u8>, events: &mut Vec<SessionEvent>) {
        match option {
            option::TTYPE => {
                if data.first() == Some(&ttype::SEND)
                    && self.negotiator.is_enabled(Side::Local, option::TTYPE)
                {
                    self.send_terminal_type();
                }
            }
            // Only we send NAWS; anything from the server is ignored.
            option::NAWS => {}
            _ => events.push(SessionEvent::Subnegotiation { option, data }),
        }
    }

    /// Sends the next terminal type. Per RFC 1091 the last entry is repeated
    /// once to mark the end of the list; the following request starts over.
    fn send_terminal_type(&mut self) {
        let name = self.terminal_types[self.ttype_index].clone();
        let last = self.terminal_types.len() - 1;
        if self.ttype_index < last {
            self.ttype_index += 1;
        } else if self.ttype_repeated {
            self.ttype_index = 0;
            self.ttype_repeated = false;
        } else {
            self.ttype_repeated = true;
        }
        let mut payload = vec![ttype::IS];
        payload.extend(name.bytes());
        self.output
            .extend(encoder::subnegotiation(option::TTYPE, &payload));
    }

    fn send_naws(&mut self) {
        let (columns, rows) = self.window_size;
        let mut payload = Vec::with_capacity(4);
        payload.extend(columns.to_be_bytes());
        payload.extend(rows.to_be_bytes());
        self.output
            .extend(encoder::subnegotiation(option::NAWS, &payload));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::telnet::commands::{DO, DONT, IAC, SB, SE, WILL, WONT};

    fn ttype_is(name: &str) -> Vec<u8> {
        let mut out = vec![IAC, SB, option::TTYPE, ttype::IS];
        out.extend(name.bytes());
        out.extend([IAC, SE]);
        out
    }

    const TTYPE_SEND: [u8; 6] = [IAC, SB, option::TTYPE, ttype::SEND, IAC, SE];

    #[test]
    fn refuses_unsupported_options() {
        let mut s = TelnetSession::default();
        s.receive(&[IAC, WILL, option::MCCP2, IAC, DO, option::BINARY]);
        assert_eq!(
            s.take_output(),
            vec![IAC, DONT, option::MCCP2, IAC, WONT, option::BINARY]
        );
    }

    #[test]
    fn remote_echo_is_reported() {
        let mut s = TelnetSession::default();
        let events = s.receive(&[IAC, WILL, option::ECHO]);
        assert!(events.contains(&SessionEvent::RemoteEcho(true)));
        assert!(s.remote_echo());
        assert_eq!(s.take_output(), vec![IAC, DO, option::ECHO]);

        let events = s.receive(&[IAC, WONT, option::ECHO]);
        assert!(events.contains(&SessionEvent::RemoteEcho(false)));
        assert!(!s.remote_echo());
        assert_eq!(s.take_output(), vec![IAC, DONT, option::ECHO]);
    }

    #[test]
    fn go_ahead_and_eor_are_prompts() {
        let mut s = TelnetSession::default();
        s.receive(&[IAC, WILL, option::EOR]);
        assert_eq!(s.take_output(), vec![IAC, DO, option::EOR]);
        assert_eq!(
            s.receive(b"HP:10>\xff\xf9Mana>\xff\xef"),
            vec![
                SessionEvent::Data(b"HP:10>".to_vec()),
                SessionEvent::Prompt,
                SessionEvent::Data(b"Mana>".to_vec()),
                SessionEvent::Prompt,
            ]
        );
    }

    #[test]
    fn terminal_type_cycles_mtts_style() {
        let mut s = TelnetSession::default();
        s.receive(&[IAC, DO, option::TTYPE]);
        assert_eq!(s.take_output(), vec![IAC, WILL, option::TTYPE]);
        let mut sent = Vec::new();
        for _ in 0..5 {
            s.receive(&TTYPE_SEND);
            sent.push(s.take_output());
        }
        assert_eq!(
            sent,
            vec![
                ttype_is("MUDFORGE"),
                ttype_is("ANSI"),
                ttype_is("MTTS 9"),
                ttype_is("MTTS 9"),
                ttype_is("MUDFORGE"),
            ]
        );
    }

    #[test]
    fn terminal_type_not_sent_unless_negotiated() {
        let mut s = TelnetSession::default();
        s.receive(&TTYPE_SEND);
        assert!(s.take_output().is_empty());
    }

    #[test]
    fn naws_sent_on_enable_and_on_resize() {
        let mut s = TelnetSession::new(TelnetConfig {
            window_size: (100, 40),
            ..TelnetConfig::default()
        });
        s.set_window_size(120, 50); // not enabled yet: nothing sent
        assert!(s.take_output().is_empty());

        s.receive(&[IAC, DO, option::NAWS]);
        assert_eq!(
            s.take_output(),
            vec![
                IAC,
                WILL,
                option::NAWS,
                IAC,
                SB,
                option::NAWS,
                0,
                120,
                0,
                50,
                IAC,
                SE
            ]
        );

        s.set_window_size(120, 50); // unchanged
        assert!(s.take_output().is_empty());

        s.set_window_size(255, 300);
        assert_eq!(
            s.take_output(),
            vec![IAC, SB, option::NAWS, 0, IAC, IAC, 1, 44, IAC, SE]
        );
    }

    #[test]
    fn unhandled_subnegotiation_is_passed_through() {
        let mut s = TelnetSession::default();
        let events = s.receive(&[IAC, SB, option::GMCP, b'h', b'i', IAC, SE]);
        assert_eq!(
            events,
            vec![SessionEvent::Subnegotiation {
                option: option::GMCP,
                data: b"hi".to_vec(),
            }]
        );
    }

    #[test]
    fn send_line_is_encoded() {
        let mut s = TelnetSession::default();
        s.send_line("say hi");
        assert_eq!(s.take_output(), b"say hi\r\n");
    }
}
