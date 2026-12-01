mod terminal_view;

use eframe::egui;
use std::sync::Arc;
use tokio::sync::mpsc;

use mudforge::network::{self, ConnectionHandle, NetworkEvent};
use mudforge::telnet::TelnetConfig;
use mudforge::terminal::{Palette, Terminal};
use terminal_view::TerminalView;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConnectionState {
    Disconnected,
    Connecting,
    Connected,
}

pub struct MudForgeApp {
    runtime: tokio::runtime::Handle,
    ctx: egui::Context,
    host: String,
    port: String,
    command: String,
    terminal: Terminal,
    view: TerminalView,
    connection: Option<ConnectionHandle>,
    events: Option<mpsc::UnboundedReceiver<NetworkEvent>>,
    state: ConnectionState,
    /// Server is echoing input (e.g. password prompt): mask and don't echo.
    remote_echo: bool,
    status: String,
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
            connection: None,
            events: None,
            state: ConnectionState::Disconnected,
            remote_echo: false,
            status: "Not connected".into(),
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
            ..TelnetConfig::default()
        };
        self.terminal.reset_stream();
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
        self.status = "Disconnected by user".into();
        self.terminal.system("[Disconnected by user]");
    }

    fn send_command(&mut self) {
        // Blank lines are sent too: many MUDs use them ("press return").
        let command = std::mem::take(&mut self.command);
        let Some(connection) = &self.connection else {
            return;
        };
        match connection.send_line(command.clone()) {
            Ok(()) if !self.remote_echo => self.terminal.echo_input(&command),
            Ok(()) => {}
            Err(error) => self.terminal.system(&format!("[Send failed: {error}]")),
        }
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
                NetworkEvent::Protocol(_) => {}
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
            if ui.button("Clear scrollback").clicked() {
                self.terminal.clear();
                ui.close();
            }
        });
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

        let size = egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ctx, |ui| self.view.show(ui, &self.terminal))
            .inner;
        self.report_window_size(size);
    }
}
