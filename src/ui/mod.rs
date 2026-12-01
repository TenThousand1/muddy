mod status_panel;
mod terminal_view;

use eframe::egui;
use std::sync::Arc;
use tokio::sync::mpsc;

use mudforge::network::{self, ConnectionHandle, NetworkEvent};
use mudforge::telnet::{Protocols, SessionEvent, TelnetConfig};
use mudforge::terminal::{Encoding, Palette, Terminal};
use status_panel::MudData;
use terminal_view::{LinkAction, TerminalView};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConnectionState {
    Disconnected,
    Connecting,
    Connected,
}

/// Protocol state of the current connection, for the indicators.
#[derive(Debug, Default)]
struct ProtocolStatus {
    compressing: bool,
    mxp: bool,
    gmcp: bool,
    msdp: bool,
    charset: Option<String>,
}

pub struct MudForgeApp {
    runtime: tokio::runtime::Handle,
    ctx: egui::Context,
    host: String,
    port: String,
    command: String,
    terminal: Terminal,
    view: TerminalView,
    data: MudData,
    connection: Option<ConnectionHandle>,
    events: Option<mpsc::UnboundedReceiver<NetworkEvent>>,
    state: ConnectionState,
    /// Server is echoing input (e.g. password prompt): mask and don't echo.
    remote_echo: bool,
    status: String,
    protocol_status: ProtocolStatus,
    /// Protocols to offer on the next connection.
    protocols: Protocols,
    /// Text encoding chosen in the View menu.
    encoding: Encoding,
    show_status_panel: bool,
    /// Output area size in characters, as last measured.
    window_size: (u16, u16),
    focus_command: bool,
}

impl MudForgeApp {
    /// `connect_to` (host, port) connects immediately, e.g. from the command line.
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        runtime: tokio::runtime::Handle,
        connect_to: Option<(String, String)>,
    ) -> Self {
        let mut app = Self {
            runtime,
            ctx: cc.egui_ctx.clone(),
            host: "localhost".into(),
            port: "4000".into(),
            command: String::new(),
            terminal: Terminal::default(),
            view: TerminalView::default(),
            data: MudData::default(),
            connection: None,
            events: None,
            state: ConnectionState::Disconnected,
            remote_echo: false,
            status: "Not connected".into(),
            protocol_status: ProtocolStatus::default(),
            protocols: Protocols::default(),
            encoding: Encoding::default(),
            show_status_panel: true,
            window_size: TelnetConfig::default().window_size,
            focus_command: false,
        };
        if let Some((host, port)) = connect_to {
            app.host = host;
            app.port = port;
            app.start_connection();
        }
        app
    }

    fn start_connection(&mut self) {
        let Ok(port) = self.port.trim().parse::<u16>() else {
            self.status = "Port must be a number between 1 and 65535".into();
            return;
        };
        if self.host.trim().is_empty() || port == 0 {
            self.status = "Enter a host and valid port".into();
            return;
        }

        let host = self.host.trim().to_string();
        let ctx = self.ctx.clone();
        let config = TelnetConfig {
            window_size: self.window_size,
            protocols: self.protocols,
            ..TelnetConfig::default()
        };
        self.terminal.reset_stream();
        self.terminal.set_encoding(self.encoding);
        self.data.clear();
        self.protocol_status = ProtocolStatus::default();
        self.terminal
            .system(&format!("[Connecting to {host}:{port}...]"));
        let (handle, events) = network::connect(
            &self.runtime,
            host,
            port,
            config,
            Arc::new(move || ctx.request_repaint()),
        );
        self.connection = Some(handle);
        self.events = Some(events);
        self.state = ConnectionState::Connecting;
        self.remote_echo = false;
    }

    fn disconnect(&mut self) {
        if let Some(connection) = self.connection.take() {
            connection.disconnect();
        }
        self.events = None;
        self.state = ConnectionState::Disconnected;
        self.remote_echo = false;
        self.protocol_status = ProtocolStatus::default();
        self.status = "Disconnected by user".into();
        self.terminal.system("[Disconnected by user]");
    }

    fn send(&mut self, command: String) {
        let Some(connection) = &self.connection else {
            return;
        };
        match connection.send_line(command.clone()) {
            Ok(()) if !self.remote_echo => self.terminal.echo_input(&command),
            Ok(()) => {}
            Err(error) => self.terminal.system(&format!("[Send failed: {error}]")),
        }
    }

    fn send_command(&mut self) {
        // Blank lines are sent too: many MUDs use them ("press return").
        let command = std::mem::take(&mut self.command);
        self.send(command);
    }

    fn poll_network(&mut self) {
        let mut received = Vec::new();
        if let Some(events) = &mut self.events {
            while let Ok(event) = events.try_recv() {
                received.push(event);
            }
        }
        for event in received {
            match event {
                NetworkEvent::Connected => {
                    self.state = ConnectionState::Connected;
                    self.status = format!("Connected to {}:{}", self.host.trim(), self.port.trim());
                    self.terminal.system("[Connected]");
                    self.focus_command = true;
                }
                NetworkEvent::Disconnected(reason) => {
                    self.state = ConnectionState::Disconnected;
                    self.remote_echo = false;
                    self.protocol_status = ProtocolStatus::default();
                    self.status = format!("Disconnected: {reason}");
                    self.terminal.reset_stream();
                    self.terminal.system(&format!("[Disconnected: {reason}]"));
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
        // MXP VERSION/SUPPORT answers.
        for reply in self.terminal.take_replies() {
            if let Some(connection) = &self.connection {
                let _ = connection.send_line(reply);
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
                // The server's choice applies unless the user picked a fixed
                // encoding in the View menu.
                // Auto already decodes UTF-8 (and tolerates stray Latin-1),
                // so only a non-UTF-8 agreement changes the decoder.
                if self.encoding == Encoding::Auto
                    && let Some(encoding) = Encoding::from_charset(&name)
                    && encoding != Encoding::Utf8
                {
                    self.terminal.set_encoding(encoding);
                }
                status.charset = Some(name);
            }
            SessionEvent::Gmcp(message) => {
                status.gmcp = true;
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

    fn link_action(&mut self, action: LinkAction) {
        match action {
            LinkAction::Send(command) => self.send(command),
            LinkAction::Prompt(command) => {
                self.command = command;
                self.focus_command = true;
            }
            LinkAction::OpenUrl(url) => {
                // Only web links; never file: or other schemes from a server.
                let lower = url.to_ascii_lowercase();
                if lower.starts_with("http://") || lower.starts_with("https://") {
                    self.ctx.open_url(egui::OpenUrl::new_tab(url));
                } else {
                    self.terminal
                        .system(&format!("[Not opening non-web link: {url}]"));
                }
            }
        }
    }

    fn report_window_size(&mut self, size: (u16, u16)) {
        if size != self.window_size {
            self.window_size = size;
            if let Some(connection) = &self.connection {
                let _ = connection.set_window_size(size.0, size.1);
            }
        }
    }

    fn view_menu(&mut self, ui: &mut egui::Ui) {
        ui.menu_button("View", |ui| {
            ui.add(
                egui::Slider::new(&mut self.view.font_size, 8.0..=32.0)
                    .step_by(1.0)
                    .text("Font size"),
            );
            ui.checkbox(&mut self.show_status_panel, "Status panel (GMCP/MSDP)");
            ui.separator();
            ui.label("Colors");
            for (name, preset) in Palette::PRESETS {
                let bold_is_bright = self.view.palette.bold_is_bright;
                let palette = Palette {
                    bold_is_bright,
                    ..preset()
                };
                if ui.radio(self.view.palette == palette, name).clicked() {
                    self.view.palette = palette;
                }
            }
            ui.checkbox(
                &mut self.view.palette.bold_is_bright,
                "Show bold colors as bright",
            );
            ui.separator();
            ui.label("Text encoding");
            for encoding in Encoding::ALL {
                if ui
                    .radio(self.encoding == encoding, encoding.label())
                    .clicked()
                {
                    self.encoding = encoding;
                    self.terminal.set_encoding(encoding);
                }
            }
            ui.separator();
            ui.menu_button("Protocols (next connection)", |ui| {
                let p = &mut self.protocols;
                ui.checkbox(&mut p.mccp, "MCCP compression");
                ui.checkbox(&mut p.gmcp, "GMCP");
                ui.checkbox(&mut p.msdp, "MSDP");
                ui.checkbox(&mut p.mssp, "MSSP");
                ui.checkbox(&mut p.mxp, "MXP");
                ui.checkbox(&mut p.charset, "CHARSET");
            });
            ui.separator();
            if ui.button("Clear scrollback").clicked() {
                self.terminal.clear();
                ui.close();
            }
        });
    }

    fn protocol_badges(&self, ui: &mut egui::Ui) {
        let status = &self.protocol_status;
        let badge = |ui: &mut egui::Ui, on: bool, text: &str, tip: &str| {
            if on {
                ui.label(egui::RichText::new(text).small().strong())
                    .on_hover_text(tip);
            }
        };
        badge(
            ui,
            status.compressing,
            "MCCP",
            "Server output is compressed",
        );
        badge(ui, status.gmcp, "GMCP", "Receiving GMCP data");
        badge(ui, status.msdp, "MSDP", "Receiving MSDP data");
        badge(ui, status.mxp, "MXP", "MXP tags and links enabled");
        if let Some(charset) = &status.charset {
            badge(ui, true, charset, "Character set agreed with the server");
        }
    }
}

impl eframe::App for MudForgeApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_network();
        let editable = self.state == ConnectionState::Disconnected;
        let connected = self.state == ConnectionState::Connected;

        egui::TopBottomPanel::top("connection_bar").show(ctx, |ui| {
            ui.horizontal(|ui| {
                self.view_menu(ui);
                ui.separator();
                ui.label("Host");
                let host = ui.add_enabled(
                    editable,
                    egui::TextEdit::singleline(&mut self.host).desired_width(180.0),
                );
                ui.label("Port");
                let port = ui.add_enabled(
                    editable,
                    egui::TextEdit::singleline(&mut self.port).desired_width(65.0),
                );
                let enter = (host.lost_focus() || port.lost_focus())
                    && ui.input(|i| i.key_pressed(egui::Key::Enter));
                match self.state {
                    ConnectionState::Disconnected => {
                        if ui.button("Connect").clicked() || enter {
                            self.start_connection();
                        }
                    }
                    ConnectionState::Connecting => {
                        if ui.button("Cancel").clicked() {
                            self.disconnect();
                        }
                        ui.spinner();
                    }
                    ConnectionState::Connected => {
                        if ui.button("Disconnect").clicked() {
                            self.disconnect();
                        }
                    }
                }
                ui.separator();
                ui.label(&self.status);
                self.protocol_badges(ui);
            });
        });

        egui::TopBottomPanel::bottom("command_bar").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(if self.remote_echo { "🔒" } else { ">" });
                let response = ui.add_enabled(
                    connected,
                    egui::TextEdit::singleline(&mut self.command)
                        .password(self.remote_echo)
                        .font(egui::TextStyle::Monospace)
                        .desired_width(ui.available_width() - 60.0)
                        .hint_text(if self.remote_echo {
                            "Hidden input (server echo)"
                        } else {
                            "Enter a command..."
                        }),
                );
                let enter = response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let clicked = ui
                    .add_enabled(connected, egui::Button::new("Send"))
                    .clicked();
                if connected && (enter || clicked) {
                    self.send_command();
                    self.focus_command = true;
                }
                // Typing goes to the command line unless another widget
                // (host/port box, menu) has focus, as in other MUD clients.
                let nothing_focused = ui.memory(|m| m.focused().is_none());
                if connected && (self.focus_command || nothing_focused) {
                    response.request_focus();
                    self.focus_command = false;
                }
            });
        });

        if self.show_status_panel && !self.data.is_empty() {
            egui::SidePanel::right("status_panel")
                .resizable(true)
                .default_width(260.0)
                .show(ctx, |ui| {
                    ui.heading("Status");
                    self.data.show(ui);
                });
        }

        let output = egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ctx, |ui| self.view.show(ui, &self.terminal))
            .inner;
        self.report_window_size(output.size);
        if let Some(action) = output.action {
            self.link_action(action);
        }
    }
}
