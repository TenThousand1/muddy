//! One tab: a connection with its terminal, history, automation, log and
//! capture panels. Contains no drawing code.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

use eframe::egui;
use tokio::sync::mpsc;

use muddy::automation::{AliasSet, History, RateLimiter, TriggerSet, expand_input};
use muddy::config::{Profile, Settings};
use muddy::logging::SessionLog;
use muddy::network::{self, ConnectionHandle, NetworkEvent};
use muddy::telnet::{SessionEvent, TelnetConfig};
use muddy::terminal::{Color, Encoding, Line, SearchMatch, Span, Terminal};

use super::status_panel::MudData;

/// Lines kept in each capture panel.
const PANEL_LINES: usize = 2000;
/// Capture panel that receives GMCP `Comm.Channel.Text`.
pub const CHANNELS_PANEL: &str = "Channels";

/// A copy of a captured line with `[TAG] ` in front, in the dim cyan the
/// client uses for its own notes, so the channel shows at a glance.
fn tagged(line: &Line, tag: &str) -> Line {
    let mut copy = line.clone();
    copy.hidden = false;
    if !tag.is_empty() {
        copy.spans.insert(
            0,
            Span {
                text: format!("[{tag}] "),
                style: muddy::terminal::system_style(),
                link: None,
            },
        );
    }
    copy
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionState {
    Disconnected,
    Connecting,
    Connected,
}

/// Protocol state of the current connection, for the indicators.
#[derive(Debug, Default)]
pub struct ProtocolStatus {
    pub compressing: bool,
    pub mxp: bool,
    pub gmcp: bool,
    pub msdp: bool,
    pub charset: Option<String>,
    /// TLS version, when the connection is encrypted.
    pub tls: Option<String>,
}

/// Scrollback search for one session.
#[derive(Debug, Default)]
pub struct Search {
    pub open: bool,
    pub query: String,
    pub match_case: bool,
    pub matches: Vec<SearchMatch>,
    pub current: usize,
    /// Terminal version / query the matches were computed for.
    computed_for: Option<(u64, String, bool)>,
    /// Scroll to the current match on the next frame.
    pub jump: bool,
    pub focus: bool,
}

impl Search {
    /// Recomputes matches if the query or the terminal changed.
    pub fn refresh(&mut self, terminal: &Terminal) {
        let key = (terminal.version(), self.query.clone(), self.match_case);
        if self.computed_for.as_ref() == Some(&key) {
            return;
        }
        let query_changed = self
            .computed_for
            .as_ref()
            .is_none_or(|(_, q, c)| *q != key.1 || *c != key.2);
        self.matches = terminal.search(&self.query, !self.match_case);
        if query_changed {
            // New query: start at the newest match.
            self.current = self.matches.len().saturating_sub(1);
            self.jump = !self.matches.is_empty();
        } else {
            self.current = self.current.min(self.matches.len().saturating_sub(1));
        }
        self.computed_for = Some(key);
    }

    pub fn step(&mut self, forward: bool) {
        if self.matches.is_empty() {
            return;
        }
        let n = self.matches.len();
        self.current = if forward {
            (self.current + 1) % n
        } else {
            (self.current + n - 1) % n
        };
        self.jump = true;
    }

    pub fn current_match(&self) -> Option<&SearchMatch> {
        self.matches.get(self.current)
    }
}

pub struct Session {
    /// Tab title.
    pub name: String,
    /// Name of the profile used, if any.
    pub profile: Option<String>,
    pub host: String,
    pub port: String,
    /// Connect with TLS.
    pub tls: bool,
    /// With TLS, accept any certificate (from the profile).
    pub tls_accept_any: bool,
    pub command: String,
    pub history: History,
    pub terminal: Terminal,
    pub data: MudData,
    pub panels: BTreeMap<String, Terminal>,
    pub side_tab: String,
    connection: Option<ConnectionHandle>,
    events: Option<mpsc::UnboundedReceiver<NetworkEvent>>,
    pub state: ConnectionState,
    /// Server is echoing input (e.g. password prompt): mask and don't echo.
    pub remote_echo: bool,
    pub status: String,
    pub protocol_status: ProtocolStatus,
    aliases: AliasSet,
    triggers: TriggerSet,
    limiter: RateLimiter,
    flood_reported: bool,
    log: Option<SessionLog>,
    /// New output arrived while this tab was not shown.
    pub unread: bool,
    pub focus_command: bool,
    pub search: Search,
}

impl Session {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.into(),
            profile: None,
            host: String::new(),
            port: String::new(),
            tls: false,
            tls_accept_any: false,
            command: String::new(),
            history: History::default(),
            terminal: Terminal::default(),
            data: MudData::default(),
            panels: BTreeMap::new(),
            side_tab: "Status".into(),
            connection: None,
            events: None,
            state: ConnectionState::Disconnected,
            remote_echo: false,
            status: "Not connected".into(),
            protocol_status: ProtocolStatus::default(),
            aliases: AliasSet::default(),
            triggers: TriggerSet::default(),
            limiter: RateLimiter::default(),
            flood_reported: false,
            log: None,
            unread: false,
            focus_command: false,
            search: Search::default(),
        }
    }

    pub fn is_connected(&self) -> bool {
        self.state == ConnectionState::Connected
    }

    pub fn is_logging(&self) -> bool {
        self.log.is_some()
    }

    /// The profile this session uses, if it still exists.
    pub fn profile<'a>(&self, settings: &'a Settings) -> Option<&'a Profile> {
        let name = self.profile.as_ref()?;
        settings.profiles.iter().find(|p| &p.name == name)
    }

    /// Selects a profile: fills in host/port and renames the tab.
    pub fn use_profile(&mut self, profile: &Profile) {
        self.profile = Some(profile.name.clone());
        self.host = profile.host.clone();
        self.port = profile.port.to_string();
        self.tls = profile.tls;
        self.tls_accept_any = profile.tls_accept_any_certificate;
        self.name = profile.name.clone();
    }

    /// Recompiles aliases/triggers from settings (profile ones first) and
    /// reports compile errors in the output.
    pub fn rebuild_automation(&mut self, settings: &Settings) {
        let profile = self.profile(settings);
        let (profile_aliases, profile_triggers) = profile
            .map(|p| (p.aliases.as_slice(), p.triggers.as_slice()))
            .unwrap_or_default();
        self.aliases = AliasSet::new([profile_aliases, settings.aliases.as_slice()]);
        self.triggers = TriggerSet::new([profile_triggers, settings.triggers.as_slice()]);
        self.terminal
            .set_max_lines(settings.appearance.scrollback_lines);
    }

    /// Problems in the current aliases/triggers.
    pub fn automation_errors(&self) -> Vec<String> {
        self.aliases
            .errors
            .iter()
            .chain(&self.triggers.errors)
            .cloned()
            .collect()
    }

    pub fn connect(
        &mut self,
        runtime: &tokio::runtime::Handle,
        ctx: &egui::Context,
        settings: &Settings,
        window_size: (u16, u16),
    ) {
        let host = self.host.trim().to_string();
        if host.is_empty() {
            self.status = "Enter a host (e.g. aardmud.org) or pick a profile".into();
            return;
        }
        if self.port.trim().is_empty() {
            self.status = "Enter a port (MUDs often use 23 or 4000)".into();
            return;
        }
        let port = match self.port.trim().parse::<u16>() {
            Ok(port) if port > 0 => port,
            _ => {
                self.status = "Port must be a number between 1 and 65535".into();
                return;
            }
        };
        self.name = match self.profile(settings) {
            Some(profile) => profile.name.clone(),
            None => format!("{host}:{port}"),
        };
        self.rebuild_automation(settings);
        let profile = self.profile(settings).cloned();
        let encoding = profile
            .as_ref()
            .and_then(|p| p.encoding)
            .unwrap_or(settings.appearance.encoding);

        self.terminal.reset_stream();
        self.terminal.set_encoding(encoding);
        self.data.clear();
        self.protocol_status = ProtocolStatus::default();
        self.terminal.system(&format!(
            "[Connecting to {host}:{port}{}...]",
            if self.tls { " with TLS" } else { "" }
        ));
        for error in self.automation_errors() {
            self.terminal.system(&format!("[Automation: {error}]"));
        }
        self.log = None;
        if profile.as_ref().is_some_and(|p| p.log_sessions) {
            self.start_log();
        }

        let config = TelnetConfig {
            window_size,
            protocols: settings.protocols,
            ..TelnetConfig::default()
        };
        let ctx = ctx.clone();
        let tls = network::TlsMode::from_flags(self.tls, self.tls_accept_any);
        let (handle, events) = network::connect(
            runtime,
            host,
            port,
            tls,
            config,
            Arc::new(move || ctx.request_repaint()),
        );
        self.connection = Some(handle);
        self.events = Some(events);
        self.state = ConnectionState::Connecting;
        self.remote_echo = false;
    }

    pub fn disconnect(&mut self) {
        if let Some(connection) = self.connection.take() {
            connection.disconnect();
        }
        self.events = None;
        self.state = ConnectionState::Disconnected;
        self.remote_echo = false;
        self.protocol_status = ProtocolStatus::default();
        self.status = "Disconnected by user".into();
        self.terminal.system("[Disconnected by user]");
        self.write_log("# disconnected by user");
    }

    pub fn start_log(&mut self) {
        let Some(dir) = muddy::config::logs_dir() else {
            self.terminal
                .system("[Logging unavailable: no configuration directory]");
            return;
        };
        match SessionLog::create(&dir, &self.name) {
            Ok(log) => {
                self.terminal
                    .system(&format!("[Logging to {}]", log.path().display()));
                self.log = Some(log);
            }
            Err(error) => self
                .terminal
                .system(&format!("[Could not start log: {error}]")),
        }
    }

    pub fn stop_log(&mut self) {
        if let Some(log) = self.log.take() {
            self.terminal
                .system(&format!("[Log saved: {}]", log.path().display()));
        }
    }

    fn write_log(&mut self, line: &str) {
        if let Some(log) = &mut self.log
            && let Err(error) = log.write_line(line)
        {
            self.log = None;
            self.terminal.system(&format!("[Logging stopped: {error}]"));
        }
    }

    /// Sends one command exactly as given (no aliases, no splitting).
    fn send_raw(&mut self, command: &str, echo: bool) {
        let Some(connection) = &self.connection else {
            return;
        };
        match connection.send_line(command.to_string()) {
            Ok(()) => {
                if echo {
                    self.terminal.echo_input(command);
                }
                if !self.remote_echo {
                    self.write_log(&format!("> {command}"));
                }
            }
            Err(error) => self.terminal.system(&format!("[Send failed: {error}]")),
        }
    }

    /// Handles a line from the command box: history, separators, aliases.
    /// While the server echoes (password prompts) the text is sent as-is and
    /// is not stored or logged.
    pub fn submit(&mut self, settings: &Settings) {
        let input = std::mem::take(&mut self.command);
        if self.remote_echo {
            self.send_raw(&input, false);
            return;
        }
        self.history.push(&input);
        self.send_expanded(&input, settings);
    }

    /// Sends text through separator splitting and alias expansion.
    pub fn send_expanded(&mut self, input: &str, settings: &Settings) {
        let echo = settings.input.echo_commands;
        match expand_input(input, &self.aliases, &settings.input.command_separator) {
            Ok(commands) => {
                for command in commands {
                    self.send_raw(&command, echo);
                }
            }
            Err(error) => self.terminal.system(&format!("[Not sent: {error}]")),
        }
    }

    /// Processes network events. Returns true if anything arrived.
    pub fn poll(&mut self, settings: &Settings) -> bool {
        let mut received = Vec::new();
        if let Some(events) = &mut self.events {
            while let Ok(event) = events.try_recv() {
                received.push(event);
            }
        }
        let any = !received.is_empty();
        for event in received {
            match event {
                NetworkEvent::Connected => {
                    self.state = ConnectionState::Connected;
                    self.status = format!("Connected to {}:{}", self.host.trim(), self.port.trim());
                    self.terminal.system("[Connected]");
                    self.focus_command = true;
                }
                NetworkEvent::Secure(version) => {
                    let note = if self.tls_accept_any {
                        " (certificate not checked)"
                    } else {
                        ", certificate verified"
                    };
                    self.terminal
                        .system(&format!("[Encrypted: {version}{note}]"));
                    self.protocol_status.tls = Some(version);
                }
                NetworkEvent::Disconnected(reason) => {
                    // Never connected (timeout, refused, unknown host) vs. a
                    // connection that ended.
                    let what = if self.state == ConnectionState::Connecting {
                        "Could not connect"
                    } else {
                        "Disconnected"
                    };
                    self.state = ConnectionState::Disconnected;
                    self.remote_echo = false;
                    self.protocol_status = ProtocolStatus::default();
                    // The status bar gets the short part; the output gets it all.
                    self.status = format!("{what}: {}", short_reason(&reason));
                    self.terminal.reset_stream();
                    self.terminal.system(&format!("[{what}: {reason}]"));
                    self.write_log(&format!("# disconnected: {reason}"));
                    self.connection = None;
                    self.events = None;
                }
                NetworkEvent::Data(bytes) => self.terminal.feed(&bytes),
                NetworkEvent::Prompt => self.terminal.prompt(),
                NetworkEvent::RemoteEcho(on) => self.remote_echo = on,
                NetworkEvent::Status(status) => self.status = status,
                NetworkEvent::Protocol(event) => self.protocol_event(event),
            }
        }
        self.process_finished_lines(settings);
        for reply in self.terminal.take_replies() {
            if let Some(connection) = &self.connection {
                let _ = connection.send_line(reply);
            }
        }
        any
    }

    /// Runs triggers on, and logs, every newly finished server line.
    fn process_finished_lines(&mut self, settings: &Settings) {
        for number in self.terminal.take_finished() {
            let Some(text) = self.terminal.line(number).map(|line| line.text()) else {
                continue;
            };
            self.write_log(&text);
            if self.triggers.is_empty() {
                continue;
            }
            let outcome = self.triggers.run(&text);
            if outcome.is_empty() {
                continue;
            }
            if let Some(line) = self.terminal.line_mut(number) {
                for highlight in &outcome.highlights {
                    line.restyle(highlight.start, highlight.end, |style| {
                        if let Some([r, g, b]) = highlight.fg {
                            style.fg = Color::Rgb(r, g, b);
                        }
                        if let Some([r, g, b]) = highlight.bg {
                            style.bg = Color::Rgb(r, g, b);
                        }
                    });
                }
                let copy = line.clone();
                line.hidden = outcome.gag;
                for (panel, tag) in &outcome.captures {
                    self.panels
                        .entry(panel.clone())
                        .or_insert_with(|| Terminal::new(PANEL_LINES))
                        .append_line(tagged(&copy, tag));
                }
            }
            for command in outcome.commands {
                self.trigger_send(&command, settings);
            }
        }
    }

    /// Sends trigger commands through aliases, within the rate limit.
    fn trigger_send(&mut self, input: &str, settings: &Settings) {
        let commands = match expand_input(input, &self.aliases, &settings.input.command_separator) {
            Ok(commands) => commands,
            Err(error) => {
                self.terminal
                    .system(&format!("[Trigger not sent: {error}]"));
                return;
            }
        };
        for command in commands {
            if self.limiter.allow(Instant::now()) {
                self.flood_reported = false;
                self.send_raw(&command, settings.input.echo_commands);
            } else if !self.flood_reported {
                self.flood_reported = true;
                self.terminal
                    .system("[Trigger flood: too many trigger commands, some were not sent]");
            }
        }
    }

    fn protocol_event(&mut self, event: SessionEvent) {
        let status = &mut self.protocol_status;
        match event {
            SessionEvent::Compression(on) => status.compressing = on,
            SessionEvent::Mxp(on) => {
                status.mxp = on;
                self.terminal.set_mxp(on);
            }
            SessionEvent::Charset(name) => {
                // Auto already decodes UTF-8 (and tolerates stray Latin-1),
                // so only a non-UTF-8 agreement changes the decoder.
                if self.terminal.encoding() == Encoding::Auto
                    && let Some(encoding) = Encoding::from_charset(&name)
                    && encoding != Encoding::Utf8
                {
                    self.terminal.set_encoding(encoding);
                }
                status.charset = Some(name);
            }
            SessionEvent::Gmcp(message) => {
                status.gmcp = true;
                if message.package.eq_ignore_ascii_case("Comm.Channel.Text")
                    && let Some(text) = message.data.get("text").and_then(|t| t.as_str())
                {
                    let panel = self
                        .panels
                        .entry(CHANNELS_PANEL.into())
                        .or_insert_with(|| Terminal::new(PANEL_LINES));
                    panel.feed(text.as_bytes());
                    panel.feed(b"\r\n");
                }
                self.data.set_gmcp(&message.package, message.data);
            }
            SessionEvent::Msdp(variables) => {
                status.msdp = true;
                self.data.set_msdp(variables);
            }
            SessionEvent::Mssp(variables) => self.data.set_mssp(variables),
            _ => {}
        }
    }

    pub fn set_window_size(&self, size: (u16, u16)) {
        if let Some(connection) = &self.connection {
            let _ = connection.set_window_size(size.0, size.1);
        }
    }

    pub fn set_encoding(&mut self, encoding: Encoding) {
        self.terminal.set_encoding(encoding);
    }
}

/// The first clause of a disconnect reason, for the status bar: up to the
/// first ": " or ". " (so `host:port` and version numbers stay whole).
fn short_reason(reason: &str) -> &str {
    let end = [": ", ". "]
        .iter()
        .filter_map(|separator| reason.find(separator))
        .min()
        .unwrap_or(reason.len());
    reason[..end].trim_end_matches('.').trim()
}

#[cfg(test)]
mod tests {
    use super::short_reason;

    #[test]
    fn short_reasons() {
        assert_eq!(
            short_reason("Connection timed out: no answer from h:2000 within 15 seconds."),
            "Connection timed out"
        );
        assert_eq!(
            short_reason("Unknown host \"x\": check the spelling."),
            "Unknown host \"x\""
        );
        assert_eq!(
            short_reason("Remote host closed the connection"),
            "Remote host closed the connection"
        );
        assert_eq!(
            short_reason("TLS connection to localhost:4443 failed: The certificate..."),
            "TLS connection to localhost:4443 failed"
        );
        assert_eq!(
            short_reason("Disconnected by user."),
            "Disconnected by user"
        );
        assert_eq!(short_reason(""), "");
    }
}
