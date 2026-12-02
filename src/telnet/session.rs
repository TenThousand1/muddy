//! Telnet session: decoder + negotiator + the options the client supports.
//!
//! [`TelnetSession`] is pure protocol logic with no I/O. Feed it bytes from
//! the server with [`TelnetSession::receive`], and send whatever
//! [`TelnetSession::take_output`] returns. This keeps it fully unit-testable
//! and independent of Tokio and the GUI.
//!
//! Supported options:
//!
//! | Option  | Side   | Behavior |
//! |---------|--------|----------|
//! | ECHO    | remote | server echoes; the UI should hide typed input |
//! | SGA     | both   | accepted, no behavior change |
//! | EOR     | remote | `IAC EOR` marks a prompt |
//! | TTYPE   | local  | answers SEND with MTTS cycling |
//! | NAWS    | local  | reports the output window size |
//! | CHARSET | both   | answers REQUEST with UTF-8 or Latin-1 |
//! | MCCP2   | remote | decompresses server output |
//! | GMCP    | remote | sends Core.Hello/Supports, reports messages |
//! | MSDP    | remote | asks for and REPORTs all reportable variables |
//! | MSSP    | remote | reports server status variables |
//! | MXP     | either | reports on/off; the terminal parses MXP tags |
//!
//! Each MUD protocol can be switched off in [`Protocols`]. Everything else is
//! refused.

use serde_json::{Map, Value};

use super::commands::{EOR, GA, option, ttype};
use super::decoder::{TelnetDecoder, TelnetEvent};
use super::encoder;
use super::negotiation::{Negotiator, OptionChange, OptionPolicy, Side};
use crate::protocols::charset::{self, CharsetMessage};
use crate::protocols::gmcp::{self, GmcpMessage};
use crate::protocols::mccp::Inflater;
use crate::protocols::msdp;

/// Name reported to servers (GMCP Core.Hello, MXP VERSION).
pub const CLIENT_NAME: &str = "Muddy";
/// Version reported to servers.
pub const CLIENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// GMCP packages requested with `Core.Supports.Set`.
const GMCP_SUPPORTS: [&str; 4] = ["Char 1", "Char.Status 1", "Room 1", "Comm.Channel 1"];

/// Which MUD protocols to accept. All on by default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Protocols {
    pub mccp: bool,
    pub gmcp: bool,
    pub msdp: bool,
    pub mssp: bool,
    pub mxp: bool,
    pub charset: bool,
}

impl Default for Protocols {
    fn default() -> Self {
        Self {
            mccp: true,
            gmcp: true,
            msdp: true,
            mssp: true,
            mxp: true,
            charset: true,
        }
    }
}

/// Client-side settings that affect negotiation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelnetConfig {
    /// Names sent in turn for TERMINAL-TYPE, following the MUD Terminal Type
    /// Standard: client name, terminal type, then `MTTS <bitvector>`.
    pub terminal_types: Vec<String>,
    /// Initial window size (columns, rows) reported through NAWS.
    pub window_size: (u16, u16),
    pub protocols: Protocols,
}

impl Default for TelnetConfig {
    fn default() -> Self {
        Self {
            terminal_types: vec!["MUDDY".into(), "ANSI".into(), mtts()],
            window_size: (80, 24),
            protocols: Protocols::default(),
        }
    }
}

/// The MUD Terminal Type Standard bit vector for what Muddy supports.
///
/// Bits: ANSI 1, VT100 2, UTF-8 4, 256 colors 8, mouse 16, OSC color 32,
/// screen reader 64, proxy 128, truecolor 256, MNES 512, MSLP 1024, SSL 2048.
/// We set ANSI + UTF-8 + 256 colors + truecolor = 269.
pub fn mtts() -> String {
    format!("MTTS {}", 1 | 4 | 8 | 256)
}

/// Something the rest of the client needs to know about.
#[derive(Debug, Clone, PartialEq)]
pub enum SessionEvent {
    /// Text/data bytes from the server (not yet decoded or ANSI-parsed).
    Data(Vec<u8>),
    /// The server marked the end of a prompt (GA or EOR).
    Prompt,
    /// Server-side echo turned on (`true`) or off. While on, the client
    /// should not echo typed input locally; this is how password prompts work.
    RemoteEcho(bool),
    /// MCCP compression started (`true`) or ended.
    Compression(bool),
    /// MXP was enabled or disabled.
    Mxp(bool),
    /// The server and client agreed on a character set.
    Charset(String),
    /// A GMCP message from the server.
    Gmcp(GmcpMessage),
    /// MSDP variables from the server.
    Msdp(Map<String, Value>),
    /// MSSP server status variables.
    Mssp(Map<String, Value>),
    /// Any option side enabled or disabled (for diagnostics).
    OptionChanged(OptionChange),
    /// A subnegotiation for an option this module does not handle itself.
    Subnegotiation { option: u8, data: Vec<u8> },
    /// Unrecoverable protocol error (e.g. corrupt compressed data). The
    /// connection should be closed; further input is ignored.
    Error(String),
}

/// Protocol state for one connection. See the module docs.
#[derive(Debug)]
pub struct TelnetSession {
    decoder: TelnetDecoder,
    negotiator: Negotiator,
    protocols: Protocols,
    terminal_types: Vec<String>,
    ttype_index: usize,
    ttype_repeated: bool,
    window_size: (u16, u16),
    output: Vec<u8>,
    inflater: Option<Inflater>,
    /// True while decoding decompressed bytes (MCCP cannot restart there).
    inside_compressed: bool,
    /// Compressed / decompressed byte totals of finished MCCP streams.
    compression_totals: (u64, u64),
    msdp_reported: bool,
    mxp_on: bool,
    failed: bool,
}

impl Default for TelnetSession {
    fn default() -> Self {
        Self::new(TelnetConfig::default())
    }
}

impl TelnetSession {
    pub fn new(config: TelnetConfig) -> Self {
        let protocols = config.protocols;
        let mut negotiator = Negotiator::new();
        let policy = |local, remote| OptionPolicy { local, remote };
        negotiator.set_policy(option::ECHO, policy(false, true));
        negotiator.set_policy(option::EOR, policy(false, true));
        negotiator.set_policy(option::SGA, policy(true, true));
        negotiator.set_policy(option::TTYPE, policy(true, false));
        negotiator.set_policy(option::NAWS, policy(true, false));
        negotiator.set_policy(
            option::CHARSET,
            policy(protocols.charset, protocols.charset),
        );
        negotiator.set_policy(option::MCCP2, policy(false, protocols.mccp));
        negotiator.set_policy(option::GMCP, policy(false, protocols.gmcp));
        negotiator.set_policy(option::MSDP, policy(false, protocols.msdp));
        negotiator.set_policy(option::MSSP, policy(false, protocols.mssp));
        negotiator.set_policy(option::MXP, policy(protocols.mxp, protocols.mxp));

        let mut terminal_types = config.terminal_types;
        if terminal_types.is_empty() {
            terminal_types.push("UNKNOWN".into());
        }
        Self {
            decoder: TelnetDecoder::new(),
            negotiator,
            protocols,
            terminal_types,
            ttype_index: 0,
            ttype_repeated: false,
            window_size: config.window_size,
            output: Vec::new(),
            inflater: None,
            inside_compressed: false,
            compression_totals: (0, 0),
            msdp_reported: false,
            mxp_on: false,
            failed: false,
        }
    }

    /// Processes bytes from the server. Replies are queued for
    /// [`take_output`](Self::take_output).
    pub fn receive(&mut self, input: &[u8]) -> Vec<SessionEvent> {
        let mut events = Vec::new();
        let mut rest = input;
        while !rest.is_empty() && !self.failed {
            if let Some(mut inflater) = self.inflater.take() {
                match inflater.inflate(rest) {
                    Ok(result) => {
                        rest = &rest[result.consumed..];
                        self.inside_compressed = true;
                        self.decode_plain(&result.data, &mut events);
                        self.inside_compressed = false;
                        if result.finished {
                            let (compressed, plain) = inflater.totals();
                            self.compression_totals.0 += compressed;
                            self.compression_totals.1 += plain;
                            events.push(SessionEvent::Compression(false));
                        } else {
                            self.inflater = Some(inflater);
                            if result.consumed == 0 {
                                break;
                            }
                        }
                    }
                    Err(error) => {
                        self.failed = true;
                        events.push(SessionEvent::Error(error.to_string()));
                    }
                }
            } else {
                let consumed = self.decode_plain(rest, &mut events);
                rest = &rest[consumed..];
            }
        }
        events
    }

    /// Decodes uncompressed Telnet, stopping after an MCCP start so the
    /// caller can switch to decompression. Returns bytes consumed.
    fn decode_plain(&mut self, input: &[u8], events: &mut Vec<SessionEvent>) -> usize {
        // Always pause after an MCCP2 subnegotiation: whether it starts
        // compression depends on negotiation events earlier in this same
        // chunk, which are only handled below.
        let stop = (!self.inside_compressed).then_some(option::MCCP2);
        let (decoded, consumed) = self.decoder.decode_until(input, stop);
        for event in decoded {
            self.handle_event(event, events);
        }
        consumed
    }

    fn handle_event(&mut self, event: TelnetEvent, events: &mut Vec<SessionEvent>) {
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
                    self.apply_change(change, events);
                }
            }
            TelnetEvent::Subnegotiation { option, data } => {
                self.handle_subnegotiation(option, data, events);
            }
        }
    }

    /// Takes all bytes queued for the server.
    pub fn take_output(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.output)
    }

    /// Queues one line of user input.
    pub fn send_line(&mut self, line: &str) {
        self.output.extend(encoder::encode_line(line));
    }

    /// Queues a GMCP message, if GMCP is enabled. Returns whether it was sent.
    pub fn send_gmcp(&mut self, message: &GmcpMessage) -> bool {
        if !self.negotiator.is_enabled(Side::Remote, option::GMCP) {
            return false;
        }
        self.output
            .extend(encoder::subnegotiation(option::GMCP, &message.encode()));
        true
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

    /// True while MCCP compression is active.
    pub fn is_compressing(&self) -> bool {
        self.inflater.is_some()
    }

    /// (compressed bytes received, decompressed bytes), all MCCP streams.
    pub fn compression_totals(&self) -> (u64, u64) {
        let (mut compressed, mut plain) = self.compression_totals;
        if let Some(inflater) = &self.inflater {
            let (c, p) = inflater.totals();
            compressed += c;
            plain += p;
        }
        (compressed, plain)
    }

    pub fn is_enabled(&self, side: Side, option: u8) -> bool {
        self.negotiator.is_enabled(side, option)
    }

    fn mxp_enabled(&self) -> bool {
        self.negotiator.is_enabled(Side::Remote, option::MXP)
            || self.negotiator.is_enabled(Side::Local, option::MXP)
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
            (Side::Remote, option::GMCP) if change.enabled => {
                self.send_gmcp(&gmcp::hello(CLIENT_NAME, CLIENT_VERSION));
                self.send_gmcp(&gmcp::supports_set(&GMCP_SUPPORTS));
            }
            (Side::Remote, option::MSDP) if change.enabled => {
                self.msdp_reported = false;
                let list = msdp::encode_command("LIST", &["REPORTABLE_VARIABLES"]);
                self.output
                    .extend(encoder::subnegotiation(option::MSDP, &list));
            }
            (_, option::MXP) => {
                // Either side can carry MXP; report the combined state when
                // it changes.
                let enabled = self.mxp_enabled();
                if enabled != self.mxp_on {
                    self.mxp_on = enabled;
                    events.push(SessionEvent::Mxp(enabled));
                }
            }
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
            option::MCCP2 => {
                if !self.inside_compressed
                    && self.inflater.is_none()
                    && self.negotiator.is_enabled(Side::Remote, option::MCCP2)
                {
                    self.inflater = Some(Inflater::new());
                    events.push(SessionEvent::Compression(true));
                }
            }
            option::GMCP if self.protocols.gmcp => {
                if let Some(message) = GmcpMessage::parse(&data) {
                    events.push(SessionEvent::Gmcp(message));
                }
            }
            option::MSDP if self.protocols.msdp => {
                let variables = msdp::parse(&data);
                self.report_msdp_variables(&variables);
                events.push(SessionEvent::Msdp(variables));
            }
            option::MSSP if self.protocols.mssp => {
                events.push(SessionEvent::Mssp(msdp::parse(&data)))
            }
            option::CHARSET if self.protocols.charset => self.handle_charset(&data, events),
            // `IAC SB MXP IAC SE` is the server's "MXP starts now" marker
            // (sent by e.g. Discworld and Materia Magica). MXP is already on
            // from negotiation, so there is nothing more to do.
            option::MXP if self.mxp_on => {}
            _ => events.push(SessionEvent::Subnegotiation { option, data }),
        }
    }

    /// After `LIST REPORTABLE_VARIABLES`, asks the server to REPORT them all.
    fn report_msdp_variables(&mut self, variables: &Map<String, Value>) {
        if self.msdp_reported {
            return;
        }
        let Some(Value::Array(names)) = variables.get("REPORTABLE_VARIABLES") else {
            return;
        };
        let names: Vec<&str> = names.iter().filter_map(Value::as_str).collect();
        if names.is_empty() {
            return;
        }
        self.msdp_reported = true;
        let report = msdp::encode_command("REPORT", &names);
        self.output
            .extend(encoder::subnegotiation(option::MSDP, &report));
    }

    fn handle_charset(&mut self, data: &[u8], events: &mut Vec<SessionEvent>) {
        match CharsetMessage::parse(data) {
            CharsetMessage::Request(offered) => {
                let reply = match charset::choose(&offered) {
                    Some(name) => {
                        events.push(SessionEvent::Charset(name.clone()));
                        charset::accepted(&name)
                    }
                    None => charset::rejected(),
                };
                self.output
                    .extend(encoder::subnegotiation(option::CHARSET, &reply));
            }
            CharsetMessage::Accepted(name) => events.push(SessionEvent::Charset(name)),
            CharsetMessage::Rejected | CharsetMessage::Other => {}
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
        s.receive(&[IAC, WILL, 99, IAC, DO, option::BINARY]);
        assert_eq!(
            s.take_output(),
            vec![IAC, DONT, 99, IAC, WONT, option::BINARY]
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
                ttype_is("MUDDY"),
                ttype_is("ANSI"),
                ttype_is("MTTS 269"),
                ttype_is("MTTS 269"),
                ttype_is("MUDDY"),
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
        let events = s.receive(&[IAC, SB, 99, b'h', b'i', IAC, SE]);
        assert_eq!(
            events,
            vec![SessionEvent::Subnegotiation {
                option: 99,
                data: b"hi".to_vec(),
            }]
        );
    }

    fn sb(option: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = vec![IAC, SB, option];
        out.extend_from_slice(payload);
        out.extend([IAC, SE]);
        out
    }

    fn data_of(events: &[SessionEvent]) -> Vec<u8> {
        events
            .iter()
            .filter_map(|e| match e {
                SessionEvent::Data(d) => Some(d.clone()),
                _ => None,
            })
            .flatten()
            .collect()
    }

    fn compressed(text: &[u8]) -> Vec<u8> {
        miniz_oxide::deflate::compress_to_vec_zlib(text, 6)
    }

    #[test]
    fn mccp_switches_to_compressed_stream_mid_read() {
        let mut s = TelnetSession::default();
        s.receive(&[IAC, WILL, option::MCCP2]);
        assert_eq!(s.take_output(), vec![IAC, DO, option::MCCP2]);

        let mut input = b"before ".to_vec();
        input.extend(sb(option::MCCP2, &[]));
        input.extend(compressed(b"inside \xff\xff\xff\xf9"));
        input.extend(b"after");
        let events = s.receive(&input);
        assert!(events.contains(&SessionEvent::Compression(true)));
        assert!(events.contains(&SessionEvent::Compression(false)));
        assert!(events.contains(&SessionEvent::Prompt));
        assert_eq!(data_of(&events), b"before inside \xffafter");
        assert!(!s.is_compressing());
        let (compressed_bytes, plain_bytes) = s.compression_totals();
        assert!(compressed_bytes > 0);
        assert_eq!(plain_bytes, 11);
    }

    #[test]
    fn mccp_split_at_every_byte() {
        let mut stream = vec![IAC, WILL, option::MCCP2];
        stream.extend(b"hello ");
        stream.extend(sb(option::MCCP2, &[]));
        let mut inner = b"compressed text ".repeat(20);
        inner.extend(sb(option::GMCP, br#"Char.Vitals {"hp":5}"#));
        inner.extend(b"tail");
        stream.extend(compressed(&inner));
        stream.extend(b" plain again");

        let run = |chunks: Vec<&[u8]>| {
            let mut s = TelnetSession::default();
            let mut events = Vec::new();
            for chunk in chunks {
                events.extend(s.receive(chunk));
            }
            let gmcp = events
                .iter()
                .filter(|e| matches!(e, SessionEvent::Gmcp(_)))
                .count();
            (data_of(&events), gmcp)
        };
        let expected = run(vec![&stream]);
        let mut text = b"hello ".to_vec();
        text.extend(b"compressed text ".repeat(20));
        text.extend(b"tail plain again");
        assert_eq!(expected, (text, 1));
        for split in 0..=stream.len() {
            let (a, b) = stream.split_at(split);
            assert_eq!(run(vec![a, b]), expected, "split at {split}");
        }
        assert_eq!(run(stream.chunks(1).collect()), expected);
    }

    #[test]
    fn mccp_start_ignored_unless_negotiated() {
        let mut s = TelnetSession::default();
        let mut input = sb(option::MCCP2, &[]);
        input.extend(b"plain");
        let events = s.receive(&input);
        assert_eq!(data_of(&events), b"plain");
        assert!(!s.is_compressing());
    }

    #[test]
    fn mccp_corrupt_stream_is_fatal() {
        let mut s = TelnetSession::default();
        s.receive(&[IAC, WILL, option::MCCP2]);
        let mut input = sb(option::MCCP2, &[]);
        input.extend(b"definitely not zlib");
        let events = s.receive(&input);
        assert!(matches!(events.last(), Some(SessionEvent::Error(_))));
        assert!(s.receive(b"more").is_empty());
    }

    /// A small compressed packet that expands past the MCCP output limit
    /// ends the session instead of being decoded.
    #[test]
    fn mccp_decompression_bomb_is_fatal() {
        use crate::protocols::mccp::MAX_OUTPUT_PER_CALL;
        let mut s = TelnetSession::default();
        s.receive(&[IAC, WILL, option::MCCP2]);
        s.take_output();
        let mut input = b"before ".to_vec();
        input.extend(sb(option::MCCP2, &[]));
        input.extend(miniz_oxide::deflate::compress_to_vec_zlib(
            &vec![b'x'; MAX_OUTPUT_PER_CALL + 1],
            9,
        ));
        assert!(input.len() < 16 * 1024, "fits in one network read");
        let events = s.receive(&input);
        // Text before compression started still arrives; none of the
        // oversized payload does.
        assert_eq!(data_of(&events), b"before ");
        match events.last() {
            Some(SessionEvent::Error(message)) => {
                assert!(message.contains("too much compressed data"), "{message}")
            }
            other => panic!("expected an error, got {other:?}"),
        }
        assert!(s.receive(b"more").is_empty());
    }

    #[test]
    fn mccp_can_be_disabled() {
        let mut s = TelnetSession::new(TelnetConfig {
            protocols: Protocols {
                mccp: false,
                ..Protocols::default()
            },
            ..TelnetConfig::default()
        });
        s.receive(&[IAC, WILL, option::MCCP2]);
        assert_eq!(s.take_output(), vec![IAC, DONT, option::MCCP2]);
    }

    #[test]
    fn gmcp_hello_and_messages() {
        let mut s = TelnetSession::default();
        s.receive(&[IAC, WILL, option::GMCP]);
        let output = String::from_utf8_lossy(&s.take_output()).into_owned();
        assert!(output.contains("Core.Hello {"));
        assert!(output.contains(r#""client":"Muddy""#));
        assert!(output.contains(r#"Core.Supports.Set ["Char 1""#));

        let events = s.receive(&sb(option::GMCP, br#"Room.Info {"name":"Square"}"#));
        assert_eq!(
            events,
            vec![SessionEvent::Gmcp(GmcpMessage {
                package: "Room.Info".into(),
                data: serde_json::json!({"name": "Square"}),
            })]
        );
        assert!(s.send_gmcp(&GmcpMessage {
            package: "Core.Ping".into(),
            data: Value::Null,
        }));
        assert_eq!(s.take_output(), sb(option::GMCP, b"Core.Ping"));
    }

    #[test]
    fn gmcp_not_sent_before_negotiation() {
        let mut s = TelnetSession::default();
        assert!(!s.send_gmcp(&gmcp::hello("x", "1")));
        assert!(s.take_output().is_empty());
    }

    #[test]
    fn msdp_lists_then_reports_once() {
        use crate::protocols::msdp::{ARRAY_CLOSE, ARRAY_OPEN, VAL, VAR};
        let mut s = TelnetSession::default();
        s.receive(&[IAC, WILL, option::MSDP]);
        let mut expected = vec![IAC, DO, option::MSDP];
        expected.extend(sb(
            option::MSDP,
            &msdp::encode_command("LIST", &["REPORTABLE_VARIABLES"]),
        ));
        assert_eq!(s.take_output(), expected);

        let mut reply = vec![VAR];
        reply.extend(b"REPORTABLE_VARIABLES");
        reply.extend([VAL, ARRAY_OPEN, VAL]);
        reply.extend(b"HEALTH");
        reply.extend([VAL]);
        reply.extend(b"MANA");
        reply.push(ARRAY_CLOSE);
        let events = s.receive(&sb(option::MSDP, &reply));
        assert!(
            matches!(&events[0], SessionEvent::Msdp(map) if map.contains_key("REPORTABLE_VARIABLES"))
        );
        assert_eq!(
            s.take_output(),
            sb(
                option::MSDP,
                &msdp::encode_command("REPORT", &["HEALTH", "MANA"])
            )
        );
        // A second list does not trigger another REPORT.
        s.receive(&sb(option::MSDP, &reply));
        assert!(s.take_output().is_empty());
    }

    #[test]
    fn mssp_is_reported() {
        use crate::protocols::msdp::{VAL, VAR};
        let mut s = TelnetSession::default();
        s.receive(&[IAC, WILL, option::MSSP]);
        let payload = [&[VAR][..], b"NAME", &[VAL], b"Forge"].concat();
        let events = s.receive(&sb(option::MSSP, &payload));
        assert_eq!(
            events,
            vec![SessionEvent::Mssp(
                serde_json::json!({"NAME": "Forge"})
                    .as_object()
                    .unwrap()
                    .clone()
            )]
        );
    }

    #[test]
    fn charset_request_is_answered() {
        let mut s = TelnetSession::default();
        s.receive(&[IAC, DO, option::CHARSET]);
        assert_eq!(s.take_output(), vec![IAC, WILL, option::CHARSET]);
        let events = s.receive(&sb(option::CHARSET, b"\x01;ISO-8859-1;UTF-8"));
        assert_eq!(events, vec![SessionEvent::Charset("UTF-8".into())]);
        assert_eq!(s.take_output(), sb(option::CHARSET, b"\x02UTF-8"));

        let events = s.receive(&sb(option::CHARSET, b"\x01;KOI8-R"));
        assert!(events.is_empty());
        assert_eq!(s.take_output(), sb(option::CHARSET, b"\x03"));
    }

    #[test]
    fn mxp_start_marker_is_consumed() {
        let mut s = TelnetSession::default();
        s.receive(&[IAC, DO, option::MXP]);
        assert!(s.receive(&sb(option::MXP, &[])).is_empty());
    }

    #[test]
    fn mxp_reported_for_either_side() {
        let mut s = TelnetSession::default();
        let events = s.receive(&[IAC, DO, option::MXP]);
        assert!(events.contains(&SessionEvent::Mxp(true)));
        assert_eq!(s.take_output(), vec![IAC, WILL, option::MXP]);
        // Server also offers WILL: already on, no second event.
        let events = s.receive(&[IAC, WILL, option::MXP]);
        assert!(!events.contains(&SessionEvent::Mxp(true)));
        // Both sides off: reported off once.
        let events = s.receive(&[IAC, WONT, option::MXP]);
        assert!(!events.contains(&SessionEvent::Mxp(false)));
        let events = s.receive(&[IAC, DONT, option::MXP]);
        assert!(events.contains(&SessionEvent::Mxp(false)));
    }

    #[test]
    fn send_line_is_encoded() {
        let mut s = TelnetSession::default();
        s.send_line("say hi");
        assert_eq!(s.take_output(), b"say hi\r\n");
    }
}
