//! One tab: a connection with its terminal, history, automation, log and
//! capture panels. Contains no drawing code.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::mpsc as std_mpsc;
use std::time::{Duration, Instant};

use eframe::egui;
use tokio::sync::mpsc;

use muddy::automation::{AliasSet, History, RateLimiter, TriggerSet, expand_input};
use muddy::config::{Profile, Settings, SyncSettings};
use muddy::logging::SessionLog;
use muddy::mapper::sync as map_sync;
use muddy::mapper::{Cursor, REPEAT_LIMIT, RouteRecorder, WorldMap, vary_repeats};

use super::map_view::{MapAction, MapView};
use muddy::network::{self, ConnectionHandle, NetworkEvent};
use muddy::telnet::{SessionEvent, TelnetConfig};
use muddy::terminal::{Color, Encoding, Line, SearchMatch, Span, Terminal};

use super::status_panel::MudData;

/// Lines kept in each capture panel.
const PANEL_LINES: usize = 2000;
/// Capture panel that receives GMCP `Comm.Channel.Text`.
pub const CHANNELS_PANEL: &str = "Channels";
/// A changed map is written this long after its first unsaved change, so
/// walking around does not rewrite the file on every step.
const MAP_SAVE_DELAY: Duration = Duration::from_secs(30);
/// How long a walk waits for the server to answer a step before sending
/// the next one anyway.
const WALK_STEP_WAIT: Duration = Duration::from_millis(1500);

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
    /// Character to log in as automatically (from the profile); `None`
    /// logs in by hand.
    pub character: Option<String>,
    /// An automatic login in progress.
    login: Option<Login>,
    pub command: String,
    pub history: History,
    pub terminal: Terminal,
    pub data: MudData,
    pub panels: BTreeMap<String, Terminal>,
    /// Rooms seen on this server, from GMCP `Room.Info`; shared with other
    /// tabs on the same server.
    pub map: SharedMap,
    /// Where this tab's character is on `map` (another tab may share it).
    pub cursor: Cursor,
    /// Where `map` is saved; `None` if it must not be (no config directory,
    /// or the file there could not be read and must not be overwritten).
    map_path: Option<PathBuf>,
    /// When the map first changed since it was last saved.
    map_changed_at: Option<Instant>,
    /// A route being recorded for the Locations list.
    pub recorder: Option<RouteRecorder>,
    /// A walk being sent one step at a time (click-to-walk, Go, speedwalk).
    walk: Option<Walk>,
    /// The server answered since the walk's last step was sent.
    walk_answered: bool,
    /// Map sync for this tab's server, when a sync folder is set.
    sync: Option<MapSync>,
    /// Background git work that will report back.
    sync_jobs: Vec<std_mpsc::Receiver<SyncDone>>,
    /// Sync now: push once the running pull has been merged.
    push_after_pull: bool,
    /// Wakes the UI when background work finishes.
    repaint: Option<egui::Context>,
    /// This tab's map pan/zoom/follow and route editor state.
    pub map_view: MapView,
    connection: Option<ConnectionHandle>,
    events: Option<mpsc::Receiver<NetworkEvent>>,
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
            character: None,
            login: None,
            command: String::new(),
            history: History::default(),
            terminal: Terminal::default(),
            data: MudData::default(),
            panels: BTreeMap::new(),
            map: Rc::new(RefCell::new(WorldMap::new())),
            cursor: Cursor::default(),
            map_path: None,
            map_changed_at: None,
            recorder: None,
            walk: None,
            walk_answered: false,
            sync: None,
            sync_jobs: Vec::new(),
            push_after_pull: false,
            repaint: None,
            map_view: MapView::default(),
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
        // The first character logs in unless another is picked.
        self.character = profile.characters.first().map(|c| c.name.clone());
    }

    /// Looks up the chosen character's saved password and arms the login.
    fn prepare_login(&mut self, host: &str, port: u16) {
        self.login = None;
        let Some(name) = self.character.clone().filter(|n| !n.trim().is_empty()) else {
            return;
        };
        match muddy::config::credentials::password(host, port, &name) {
            Ok(Some(password)) => {
                self.login = Some(Login {
                    name,
                    password,
                    stage: LoginStage::WaitForPrompt,
                    since: Instant::now(),
                    heard: false,
                });
            }
            Ok(None) => self.terminal.system(&format!(
                "[No saved password for {name}: log in by hand, or save one in Settings > Profiles]"
            )),
            Err(error) => self.terminal.system(&format!(
                "[Could not read {name}'s password ({error}): log in by hand]"
            )),
        }
    }

    /// Moves the login on: sends the name once the server has sent its
    /// greeting and gone quiet (waiting for input), and gives up if a step
    /// takes too long. The password and Enter follow the server's echo
    /// changes (see `login_echo`).
    fn advance_login(&mut self) {
        let Some(login) = &mut self.login else {
            return;
        };
        let waited = login.since.elapsed();
        match login.stage {
            LoginStage::WaitForPrompt if login.heard && waited >= LOGIN_QUIET => {
                let name = login.name.clone();
                login.stage = LoginStage::AwaitPassword;
                login.since = Instant::now();
                self.send_raw(&name, true);
            }
            LoginStage::WaitForPrompt => {
                if waited >= LOGIN_STEP_LIMIT {
                    self.stop_login("the server never asked for a name");
                }
            }
            LoginStage::AwaitPassword | LoginStage::AwaitAccepted => {
                if waited >= LOGIN_STEP_LIMIT {
                    self.stop_login(
                        "the server did not ask for a password the usual way; finish by hand",
                    );
                }
            }
        }
    }

    /// The server switched its echo: off asks for the password (only right
    /// after we sent the name), back on means it was accepted, so press
    /// Enter (the "Hit Return" after the password) and finish.
    fn login_echo(&mut self, server_echoes: bool) {
        let Some(login) = &mut self.login else {
            return;
        };
        match (login.stage, server_echoes) {
            (LoginStage::AwaitPassword, true) => {
                let password = std::mem::take(&mut login.password);
                login.stage = LoginStage::AwaitAccepted;
                login.since = Instant::now();
                // Never echoed or logged: send_raw skips the log while the
                // server hides echo.
                self.send_raw(&password, false);
            }
            (LoginStage::AwaitAccepted, false) => {
                let name = login.name.clone();
                self.login = None;
                self.send_raw("", false);
                self.terminal.system(&format!(
                    "[Logged in {name}: name, password and Enter sent]"
                ));
            }
            _ => {}
        }
    }

    /// Text arrived: while waiting to send the name, restart the quiet
    /// timer (the name goes once the server stops talking).
    fn login_heard(&mut self) {
        if let Some(login) = &mut self.login
            && login.stage == LoginStage::WaitForPrompt
        {
            login.heard = true;
            login.since = Instant::now();
            if let Some(ctx) = &self.repaint {
                ctx.request_repaint_after(LOGIN_QUIET);
            }
        }
    }

    /// Abandons an automatic login, saying why.
    fn stop_login(&mut self, why: &str) {
        if let Some(login) = self.login.take() {
            self.terminal
                .system(&format!("[Login for {} stopped: {why}]", login.name));
        }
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
        self.repaint = Some(ctx.clone());
        self.open_map(&host, port, &settings.sync);
        self.prepare_login(&host, port);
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
        self.cursor.clear();
        self.walk = None;
        self.login = None;
        self.start_push(false);
    }

    /// Opens the map for `host:port` (see `open_local_map`), then, with a
    /// sync folder set, merges in the other computers' maps on disk and
    /// starts pulling newer ones in the background.
    fn open_map(&mut self, host: &str, port: u16, sync: &SyncSettings) {
        self.open_local_map(host, port);
        let folder = sync.maps_folder.trim();
        if folder.is_empty() {
            self.sync = None;
            return;
        }
        let dir = PathBuf::from(folder);
        let machine = map_sync::machine_name(&sync.machine);
        let own = map_sync::own_file(&dir, host, port, &machine);
        self.sync = Some(MapSync {
            dir,
            own,
            host: host.to_string(),
            port,
            label: format!("Map: {host}:{port} from {machine}"),
            machine,
        });
        self.merge_synced(false);
        self.start_pull(false);
    }

    /// Merges every computer's map file for this server into the map.
    fn merge_synced(&mut self, announce: bool) {
        let Some(sync) = &self.sync else {
            return;
        };
        let files = map_sync::server_files(&sync.dir, &sync.host, sync.port, &sync.machine);
        let (added, problems) = map_sync::merge_files(&mut self.map.borrow_mut(), &files);
        for problem in problems {
            self.terminal.system(&format!(
                "[Map sync: skipped a file it could not read: {problem}]"
            ));
        }
        if added > 0 {
            self.terminal.system(&format!(
                "[Map sync: {added} rooms from your other computers]"
            ));
        } else if announce {
            self.terminal.system("[Map sync: up to date]");
        }
        self.map_touched();
    }

    /// Pulls the sync repository in the background.
    fn start_pull(&mut self, announce: bool) {
        let Some(sync) = &self.sync else {
            return;
        };
        let dir = sync.dir.clone();
        let (tx, rx) = std_mpsc::channel();
        let repaint = self.repaint.clone();
        std::thread::spawn(move || {
            let result = map_sync::pull(&dir);
            let _ = tx.send(SyncDone::Pulled { result, announce });
            if let Some(ctx) = repaint {
                ctx.request_repaint();
            }
        });
        self.sync_jobs.push(rx);
    }

    /// Saves, writes this computer's map file into the sync folder, and
    /// commits and pushes it in the background.
    fn start_push(&mut self, announce: bool) {
        self.save_map();
        let Some(sync) = &self.sync else {
            return;
        };
        if let Err(error) = self.map.borrow().write_to(&sync.own) {
            let message = format!(
                "[Map sync: could not write {}: {error}]",
                sync.own.display()
            );
            self.terminal.system(&message);
            return;
        }
        let (dir, own, label) = (sync.dir.clone(), sync.own.clone(), sync.label.clone());
        let (tx, rx) = std_mpsc::channel();
        let repaint = self.repaint.clone();
        std::thread::spawn(move || {
            let result = map_sync::push(&dir, &own, &label);
            let _ = tx.send(SyncDone::Pushed { result, announce });
            if let Some(ctx) = repaint {
                ctx.request_repaint();
            }
        });
        self.sync_jobs.push(rx);
    }

    /// Handles finished background git work.
    fn poll_sync(&mut self) {
        let mut finished = Vec::new();
        self.sync_jobs.retain(|job| match job.try_recv() {
            Ok(done) => {
                finished.push(done);
                false
            }
            Err(std_mpsc::TryRecvError::Empty) => true,
            Err(std_mpsc::TryRecvError::Disconnected) => false,
        });
        for done in finished {
            match done {
                SyncDone::Pulled {
                    result: Ok(()),
                    announce,
                } => {
                    self.merge_synced(announce);
                    if std::mem::take(&mut self.push_after_pull) {
                        self.start_push(announce);
                    }
                }
                SyncDone::Pulled {
                    result: Err(error), ..
                } => {
                    self.push_after_pull = false;
                    self.terminal
                        .system(&format!("[Map sync: could not pull: {error}]"));
                }
                SyncDone::Pushed {
                    result: Ok(committed),
                    announce,
                } => {
                    if announce {
                        self.terminal.system(if committed {
                            "[Map sync: pushed]"
                        } else {
                            "[Map sync: nothing new to push]"
                        });
                    }
                }
                SyncDone::Pushed {
                    result: Err(error), ..
                } => self
                    .terminal
                    .system(&format!("[Map sync: could not push: {error}]")),
            }
        }
    }

    /// Opens the map for `host:port`, saving the previous server's map
    /// first if the tab is switching servers. A tab already on that server
    /// (an alt) shares its map, so both add to one map and neither
    /// overwrites the other's rooms when saving.
    fn open_local_map(&mut self, host: &str, port: u16) {
        self.cursor.clear();
        let Some(dir) = muddy::config::maps_dir() else {
            self.save_map();
            self.map_path = None;
            return;
        };
        let path = muddy::mapper::map_path(&dir, host, port);
        if self.map_path.as_ref() == Some(&path) {
            return;
        }
        self.save_map();
        self.map_changed_at = None;
        if let Some(shared) = open_map_for(&path) {
            let rooms = shared.borrow().len();
            self.terminal.system(&format!(
                "[Map: shared with another tab on this server, {rooms} rooms known]"
            ));
            self.map = shared;
            self.map_path = Some(path);
            return;
        }
        match WorldMap::load(&path) {
            Ok(map) => {
                if !map.is_empty() {
                    self.terminal
                        .system(&format!("[Map: {} rooms known for this server]", map.len()));
                }
                self.map = Rc::new(RefCell::new(map));
                remember_open_map(&path, &self.map);
                self.map_path = Some(path);
            }
            Err(error) => {
                // Keep the unreadable file as it is; map this session in
                // memory only.
                self.terminal.system(&format!(
                    "[Map file {} could not be read ({error}); this session's map will not be saved]",
                    path.display()
                ));
                self.map = Rc::new(RefCell::new(WorldMap::new()));
                self.map_path = None;
            }
        }
    }

    /// Writes the map if it changed.
    fn save_map(&mut self) {
        self.map_changed_at = None;
        let Some(path) = self.map_path.clone() else {
            return;
        };
        if !self.map.borrow().is_dirty() {
            return;
        }
        if let Err(error) = self.map.borrow_mut().save(&path) {
            self.terminal.system(&format!(
                "[Map could not be saved to {}: {error}]",
                path.display()
            ));
        }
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
        self.stop_login("you typed");
        // Typing anything (flee, a spell) takes over from a walk.
        self.stop_walk("you typed a command");
        self.history.push(&input);
        self.send_expanded(&input, settings);
    }

    /// Sends text through separator splitting and alias expansion.
    pub fn send_expanded(&mut self, input: &str, settings: &Settings) {
        let echo = settings.input.echo_commands;
        match expand_input(input, &self.aliases, &settings.input.command_separator) {
            Ok(commands) => {
                for command in commands {
                    match muddy::mapper::speedwalk::typed(
                        &command,
                        &settings.input.speedwalk_prefix,
                    ) {
                        Some(Ok(steps)) => {
                            self.send_route("speedwalk", &steps, settings);
                        }
                        Some(Err(error)) => self
                            .terminal
                            .system(&format!("[Speedwalk not sent: {error}]")),
                        None => self.send_player(&command, echo),
                    }
                }
            }
            Err(error) => self.terminal.system(&format!("[Not sent: {error}]")),
        }
    }

    /// Sends one command on the player's behalf (typed, clicked, or from a
    /// map route): recorded into a route being recorded and shown to the
    /// mapper for door learning. Trigger replies do not come through here.
    fn send_player(&mut self, command: &str, echo: bool) {
        if let Some(recorder) = &mut self.recorder {
            recorder.push(command);
        }
        self.cursor.note_command(command);
        self.send_raw(command, echo);
    }

    /// Sends a walk or saved route in one go. Repeated directions are sent
    /// in alternating spellings so the server's spam guard (same line many
    /// times in a row means a forced quit) never trips; a route that would
    /// still repeat a line [`REPEAT_LIMIT`] times is not sent at all.
    /// Returns whether it was sent.
    fn send_route(&mut self, what: &str, commands: &[String], settings: &Settings) -> bool {
        let (commands, longest) = vary_repeats(commands);
        if longest >= REPEAT_LIMIT {
            self.terminal.system(&format!(
                "[Not sent: {what} repeats the same command {longest} times in a row, \
                 and the server may disconnect you for that. Edit the route to break it up]"
            ));
            return false;
        }
        if commands.is_empty() {
            return true;
        }
        if self.walk.is_some() {
            self.stop_walk("a new walk started");
        }
        self.walk = Some(Walk {
            name: what.to_string(),
            total: commands.len(),
            steps: commands.into(),
            echo: settings.input.echo_commands,
            waiting_since: None,
        });
        self.advance_walk();
        true
    }

    /// Sends the walk's next step, or ends the walk when none are left.
    fn advance_walk(&mut self) {
        let Some(walk) = &mut self.walk else {
            return;
        };
        let Some(step) = walk.steps.pop_front() else {
            self.walk = None;
            return;
        };
        walk.waiting_since = Some(Instant::now());
        let echo = walk.echo;
        if let Some(ctx) = &self.repaint {
            // Wake up for the timeout even if the server stays quiet.
            ctx.request_repaint_after(WALK_STEP_WAIT);
        }
        self.send_player(&step, echo);
    }

    /// The server answered (a prompt, or GMCP vitals, which servers like
    /// HavenMUD send with every prompt). The next step goes out in
    /// `continue_walk`, after the reply's lines were checked for a block.
    fn walk_reply(&mut self) {
        if self.walk.is_some() {
            self.walk_answered = true;
        }
    }

    /// Sends the next step once the last one was answered, or after
    /// `WALK_STEP_WAIT` without an answer (servers with neither prompt
    /// markers nor GMCP).
    fn continue_walk(&mut self) {
        let answered = std::mem::take(&mut self.walk_answered);
        let Some(since) = self.walk.as_ref().and_then(|walk| walk.waiting_since) else {
            return;
        };
        if answered || since.elapsed() >= WALK_STEP_WAIT {
            self.advance_walk();
        }
    }

    /// Stops a walk, dropping the steps not sent yet.
    pub fn stop_walk(&mut self, why: &str) {
        if let Some(walk) = self.walk.take() {
            let left = walk.steps.len();
            if left > 0 {
                self.terminal.system(&format!(
                    "[Walk to {} stopped ({why}): {left} of {} steps not sent]",
                    walk.name, walk.total
                ));
            }
        }
    }

    /// The walk in progress: (where to, steps sent, total).
    pub fn walk_progress(&self) -> Option<(String, usize, usize)> {
        self.walk
            .as_ref()
            .map(|walk| (walk.name.clone(), walk.total - walk.steps.len(), walk.total))
    }

    /// Starts the map's save countdown if it has unsaved changes.
    fn map_touched(&mut self) {
        if self.map.borrow().is_dirty() && self.map_changed_at.is_none() {
            self.map_changed_at = Some(Instant::now());
        }
    }

    /// Carries out a button press from the Map tab.
    pub fn map_action(&mut self, action: MapAction, settings: &Settings) {
        match action {
            MapAction::StartRecording => {
                let from = self.cursor.room();
                self.recorder = Some(RouteRecorder::start(from));
                self.terminal.system(
                    "[Recording a route: the commands you send are kept until you save it on the Map tab]",
                );
            }
            MapAction::SaveRecording(name) => {
                let Some(recorder) = self.recorder.take() else {
                    return;
                };
                if name.trim().is_empty() || recorder.commands().is_empty() {
                    // Nothing lost: keep recording.
                    self.recorder = Some(recorder);
                    self.terminal
                        .system("[A location needs a name and at least one command]");
                    return;
                }
                let to = self.cursor.room();
                let location = recorder.finish(&name, to);
                let summary = format!(
                    "[Saved location {}: {} commands]",
                    location.name,
                    location.commands.len()
                );
                if self.map.borrow_mut().save_location(location) {
                    self.map_touched();
                    self.terminal.system(&summary);
                }
                self.focus_command = true;
            }
            MapAction::CancelRecording => {
                if self.recorder.take().is_some() {
                    self.terminal.system("[Route recording cancelled]");
                }
                self.focus_command = true;
            }
            MapAction::Go(name) => {
                let Some(location) = self.map.borrow().location(&name).cloned() else {
                    return;
                };
                if !self.is_connected() {
                    self.terminal.system("[Not connected]");
                    return;
                }
                // A route that starts with `recall` works from anywhere;
                // otherwise it must start where it was recorded.
                let starts_with_recall = location
                    .commands
                    .first()
                    .is_some_and(|c| c.to_lowercase().starts_with("recall"));
                let here = self.cursor.room();
                if let Some(from) = location.from
                    && here != Some(from)
                    && !starts_with_recall
                {
                    let start = self
                        .map
                        .borrow()
                        .room(from)
                        .map(|room| format!("{} (room {from})", room.name))
                        .unwrap_or_else(|| format!("room {from}"));
                    self.terminal.system(&format!(
                        "[Not sent: {} starts in {start}. Go there first, or record it again starting with recall]",
                        location.name
                    ));
                    return;
                }
                self.send_route(&location.name, &location.commands, settings);
                self.focus_command = true;
            }
            MapAction::Delete(key) => {
                if self.map.borrow_mut().remove_location(&key) {
                    self.map_touched();
                    self.terminal.system(&format!("[Deleted location {key}]"));
                }
            }
            MapAction::NewFolder(name) => {
                if self.map.borrow_mut().add_folder(&name) {
                    self.map_touched();
                    self.terminal
                        .system(&format!("[New folder {}]", name.trim()));
                }
            }
            MapAction::RemoveFolder(name) => {
                if self.map.borrow_mut().remove_folder(&name) {
                    self.map_touched();
                    self.terminal.system(&format!("[Removed folder {name}]"));
                }
            }
            MapAction::FileUnfiled(folder) => {
                let moved = self.map.borrow_mut().file_unfiled(&folder);
                self.map_touched();
                self.terminal
                    .system(&format!("[Moved {moved} unfiled locations into {folder}]"));
            }
            MapAction::WalkTo(target) => {
                if !self.is_connected() {
                    self.terminal.system("[Not connected]");
                    return;
                }
                let Some(here) = self.cursor.room() else {
                    self.terminal
                        .system("[Not sure where you are yet: type look, then click again]");
                    return;
                };
                let (name, commands, steps) = {
                    let map = self.map.borrow();
                    let name = map
                        .room(target)
                        .map_or_else(|| format!("room {target}"), |room| room.name.clone());
                    let steps = map.path(here, target).map(|steps| steps.len());
                    (name, map.walk_commands(here, target), steps)
                };
                match commands {
                    Some(commands) if commands.is_empty() => {}
                    Some(commands) => {
                        let steps = steps.unwrap_or(commands.len());
                        if self.send_route(&name, &commands, settings) {
                            self.terminal
                                .system(&format!("[Walking to {name}: {steps} steps]"));
                        }
                    }
                    None => self.terminal.system(&format!(
                        "[No known way to {name} yet: the map only walks through rooms you have been in]"
                    )),
                }
                self.focus_command = true;
            }
            MapAction::Edit { original, location } => {
                let summary = format!(
                    "[Updated location {}: {} commands]",
                    location.name,
                    location.commands.len()
                );
                if self.map.borrow_mut().update_location(&original, location) {
                    self.map_touched();
                    self.terminal.system(&summary);
                } else {
                    self.terminal.system(&format!(
                        "[Location {original} not changed: the name is taken or the route is empty]"
                    ));
                }
                self.focus_command = true;
            }
            MapAction::StopWalk => {
                self.stop_walk("Stop");
                self.focus_command = true;
            }
            MapAction::SyncNow => {
                if self.sync.is_none() {
                    self.terminal.system(
                        "[Map sync is off: set Map sync folder in Settings > Input & display, then reconnect]",
                    );
                } else {
                    self.terminal.system("[Map sync: pulling...]");
                    self.push_after_pull = true;
                    self.start_pull(true);
                }
                self.focus_command = true;
            }
            MapAction::Import {
                locations,
                keep_existing,
            } => {
                let (mut added, mut kept) = (0, 0);
                {
                    let mut map = self.map.borrow_mut();
                    for location in locations {
                        if keep_existing && map.location(&location.key()).is_some() {
                            kept += 1;
                        } else if map.save_location(location) {
                            added += 1;
                        }
                    }
                }
                self.map_touched();
                let kept = if kept > 0 {
                    format!(", kept {kept} of yours with the same name")
                } else {
                    String::new()
                };
                self.terminal.system(&format!(
                    "[Imported {added} locations{kept}. Routes start with recall: check that recall takes you where the directions start]"
                ));
                self.focus_command = true;
            }
        }
    }

    /// Processes network events. Returns true if anything arrived.
    pub fn poll(&mut self, settings: &Settings) -> bool {
        let mut received = Vec::new();
        if let Some(events) = &mut self.events {
            let more;
            (received, more) = network::take_events(events, POLL_DATA_BUDGET);
            // The rest waits for the next frame, so a flood of output
            // cannot freeze this one.
            if more && let Some(ctx) = &self.repaint {
                ctx.request_repaint();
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
                    self.cursor.clear();
                    self.walk = None;
                    self.login = None;
                    self.start_push(false);
                }
                NetworkEvent::Data(bytes) => {
                    self.terminal.feed(&bytes);
                    self.login_heard();
                }
                NetworkEvent::Prompt => {
                    self.terminal.prompt();
                    self.walk_reply();
                }
                NetworkEvent::RemoteEcho(on) => {
                    self.remote_echo = on;
                    self.login_echo(on);
                }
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
        if self
            .map_changed_at
            .is_some_and(|since| since.elapsed() >= MAP_SAVE_DELAY)
        {
            self.save_map();
        }
        self.poll_sync();
        // After the lines above were checked: a block has already stopped
        // the walk.
        self.continue_walk();
        self.advance_login();
        any
    }

    /// Runs triggers on, and logs, every newly finished server line.
    fn process_finished_lines(&mut self, settings: &Settings) {
        for number in self.terminal.take_finished() {
            let Some(text) = self.terminal.line(number).map(|line| line.text()) else {
                continue;
            };
            self.write_log(&text);
            if self.login.is_some() {
                let lower = text.to_lowercase();
                if lower.contains("wrong password") || lower.contains("illegal name") {
                    self.stop_login(text.trim());
                }
            }
            if self.walk.is_some() && muddy::mapper::walk_blocked(&text) {
                self.stop_walk(text.trim());
            }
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
                if message.package.eq_ignore_ascii_case("Room.Info") {
                    self.map
                        .borrow_mut()
                        .apply_room_info(&mut self.cursor, &message.data);
                    self.map_touched();
                }
                // Sent with every prompt by HavenMUD and others: the
                // server has answered the last walk step.
                if message.package.eq_ignore_ascii_case("Char.Vitals") {
                    self.walk_reply();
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

/// One server's map, shared by every tab connected to that server.
pub type SharedMap = Rc<RefCell<WorldMap>>;

thread_local! {
    /// Maps open in some tab, by file. Weak, so a map is let go once no tab
    /// uses it. The UI runs on one thread, so a thread-local is enough.
    static OPEN_MAPS: RefCell<HashMap<PathBuf, Weak<RefCell<WorldMap>>>> =
        RefCell::new(HashMap::new());
}

/// The map another tab already has open for this file, if any.
fn open_map_for(path: &Path) -> Option<SharedMap> {
    OPEN_MAPS.with_borrow_mut(|maps| {
        maps.retain(|_, map| map.strong_count() > 0);
        maps.get(path).and_then(Weak::upgrade)
    })
}

fn remember_open_map(path: &Path, map: &SharedMap) {
    OPEN_MAPS.with_borrow_mut(|maps| {
        maps.insert(path.to_path_buf(), Rc::downgrade(map));
    });
}

/// How long the server must be quiet after its greeting before the name
/// is sent (it is then waiting for input).
const LOGIN_QUIET: Duration = Duration::from_millis(600);
/// Longest wait for any one login step before giving up.
const LOGIN_STEP_LIMIT: Duration = Duration::from_secs(15);

/// An automatic login in progress: name, then password when the server
/// hides echo, then Enter when it shows echo again.
struct Login {
    name: String,
    /// Taken out (and so cleared) when sent.
    password: String,
    stage: LoginStage,
    /// When this stage started (or, while waiting to send the name, when
    /// the server last sent text).
    since: Instant,
    /// The server has sent something (its greeting).
    heard: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LoginStage {
    /// Waiting for the greeting to finish before sending the name.
    WaitForPrompt,
    /// Name sent; the password goes when the server hides echo.
    AwaitPassword,
    /// Password sent; Enter goes when the server shows echo again.
    AwaitAccepted,
}

/// A walk sent one step at a time, so it can be stopped: by the Stop
/// button, by typing a command, or when the server says the way is blocked.
struct Walk {
    /// Where to, for messages.
    name: String,
    /// Steps not sent yet.
    steps: std::collections::VecDeque<String>,
    total: usize,
    echo: bool,
    /// When the last step was sent; `None` before the first.
    waiting_since: Option<Instant>,
}

/// Where this tab's server's maps are shared, for map sync.
struct MapSync {
    /// The local clone of the sync repository.
    dir: PathBuf,
    /// This computer's map file for the server, inside `dir`.
    own: PathBuf,
    host: String,
    port: u16,
    machine: String,
    /// Commit message for this computer's map.
    label: String,
}

/// A finished piece of background git work.
enum SyncDone {
    Pulled {
        result: Result<(), String>,
        announce: bool,
    },
    Pushed {
        result: Result<bool, String>,
        announce: bool,
    },
}

/// Most server output (bytes) one frame processes; the rest waits for the
/// next frame.
const POLL_DATA_BUDGET: usize = 256 * 1024;

/// How long quitting waits, in total, for the last map pushes.
pub const CLOSE_PUSH_WAIT: Duration = Duration::from_secs(20);

/// Map pushes started by closing tabs, still running. Quitting waits for
/// them (see [`wait_for_closing_pushes`]); closing one tab does not.
static CLOSING_PUSHES: std::sync::Mutex<Vec<std_mpsc::Receiver<()>>> =
    std::sync::Mutex::new(Vec::new());

/// Remembers a push that signals `done` when it finishes.
fn register_closing_push(done: std_mpsc::Receiver<()>) {
    let mut pushes = CLOSING_PUSHES.lock().unwrap_or_else(|e| e.into_inner());
    // Forget the ones that already finished.
    pushes.retain(|push| matches!(push.try_recv(), Err(std_mpsc::TryRecvError::Empty)));
    pushes.push(done);
}

/// Waits for the closing tabs' map pushes, at most `limit` in total.
/// Returns how many were still running when it gave up.
pub fn wait_for_closing_pushes(limit: Duration) -> usize {
    let deadline = Instant::now() + limit;
    let pushes = std::mem::take(&mut *CLOSING_PUSHES.lock().unwrap_or_else(|e| e.into_inner()));
    pushes
        .into_iter()
        .filter(|push| {
            let left = deadline.saturating_duration_since(Instant::now());
            matches!(
                push.recv_timeout(left),
                Err(std_mpsc::RecvTimeoutError::Timeout)
            )
        })
        .count()
}

/// Closing a tab or quitting saves the map, and with sync on pushes it in
/// the background. A tab sharing its map with another open tab (an alt on
/// the same server) leaves the push to that tab, which has the newer map.
impl Drop for Session {
    fn drop(&mut self) {
        self.save_map();
        let Some(sync) = &self.sync else {
            return;
        };
        if Rc::strong_count(&self.map) > 1 {
            return;
        }
        if self.map.borrow().write_to(&sync.own).is_err() {
            return;
        }
        let (dir, own, label) = (sync.dir.clone(), sync.own.clone(), sync.label.clone());
        let (tx, rx) = std_mpsc::channel();
        std::thread::spawn(move || {
            if let Err(error) = map_sync::push(&dir, &own, &label) {
                tracing::warn!(%error, "map push on close failed");
            }
            let _ = tx.send(());
        });
        register_closing_push(rx);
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
    use super::{
        Duration, Instant, register_closing_push, short_reason, std_mpsc, wait_for_closing_pushes,
    };

    /// Unfinished pushes share one deadline instead of each getting their
    /// own; finished ones do not hold quitting up. (One test, as the list
    /// of closing pushes is shared by the whole process.)
    #[test]
    fn closing_pushes_share_one_deadline() {
        let mut stuck = Vec::new();
        for _ in 0..3 {
            let (tx, rx) = std_mpsc::channel::<()>();
            stuck.push(tx); // Kept alive: these pushes never finish.
            register_closing_push(rx);
        }
        let (done_tx, done_rx) = std_mpsc::channel();
        register_closing_push(done_rx);
        done_tx.send(()).unwrap();

        let start = Instant::now();
        assert_eq!(wait_for_closing_pushes(Duration::from_millis(300)), 3);
        let waited = start.elapsed();
        assert!(waited >= Duration::from_millis(300), "{waited:?}");
        assert!(
            waited < Duration::from_millis(800),
            "waited per push: {waited:?}"
        );
        // Nothing left to wait for afterwards.
        assert_eq!(wait_for_closing_pushes(Duration::from_secs(5)), 0);
        drop(stuck);
    }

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
