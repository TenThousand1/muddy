use eframe::egui;
use std::{collections::VecDeque, sync::Arc};
use tokio::sync::mpsc;

use mudforge::network::{self, ConnectionHandle, NetworkEvent};
use mudforge::telnet::TelnetConfig;

const MAX_LINES: usize = 5000;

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
    output: VecDeque<String>,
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
    pub fn new(cc: &eframe::CreationContext<'_>, runtime: tokio::runtime::Handle) -> Self {
        Self {
            runtime,
            ctx: cc.egui_ctx.clone(),
            host: "localhost".into(),
            port: "4000".into(),
            command: String::new(),
            output: VecDeque::new(),
            connection: None,
            events: None,
            state: ConnectionState::Disconnected,
            remote_echo: false,
            status: "Not connected".into(),
            window_size: TelnetConfig::default().window_size,
            focus_command: false,
        }
    }

    fn append_text(&mut self, text: &str) {
        for part in text.split_inclusive('\n') {
            let line = part.trim_end_matches(['\r', '\n']);
            if !line.is_empty() {
                self.output.push_back(line.to_string());
            }
        }
        while self.output.len() > MAX_LINES {
            self.output.pop_front();
        }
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

        let ctx = self.ctx.clone();
        let config = TelnetConfig {
            window_size: self.window_size,
            ..TelnetConfig::default()
        };
        let (handle, events) = network::connect(
            &self.runtime,
            self.host.trim().to_string(),
            port,
            config,
            Arc::new(move || ctx.request_repaint()),
        );
        self.connection = Some(handle);
        self.events = Some(events);
        self.state = ConnectionState::Connecting;
        self.remote_echo = false;
        self.output.clear();
    }

    fn disconnect(&mut self) {
        if let Some(connection) = self.connection.take() {
            connection.disconnect();
        }
        self.events = None;
        self.state = ConnectionState::Disconnected;
        self.remote_echo = false;
        self.status = "Disconnected by user".into();
        self.append_text("[Disconnected by user]");
    }

    fn send_command(&mut self) {
        // Blank lines are sent too: many MUDs use them ("press return").
        let command = std::mem::take(&mut self.command);
        let Some(connection) = &self.connection else {
            return;
        };
        match connection.send_line(command.clone()) {
            Ok(()) if !self.remote_echo => self.append_text(&format!("> {command}")),
            Ok(()) => {}
            Err(error) => self.append_text(&format!("[send error] {error}")),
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
                    self.append_text("[Connected]");
                    self.focus_command = true;
                }
                NetworkEvent::Disconnected(reason) => {
                    self.state = ConnectionState::Disconnected;
                    self.remote_echo = false;
                    self.status = format!("Disconnected: {reason}");
                    self.append_text(&format!("[Disconnected: {reason}]"));
                    self.connection = None;
                    self.events = None;
                }
                NetworkEvent::Data(text) => self.append_text(&text),
                // Prompts are not rendered specially until the terminal engine
                // has a line buffer (Phase 3).
                NetworkEvent::Prompt => {}
                NetworkEvent::RemoteEcho(on) => self.remote_echo = on,
                NetworkEvent::Status(status) => self.status = status,
            }
        }
    }

    /// Measures the output area in monospace character cells and reports
    /// changes to the server (NAWS).
    fn update_window_size(&mut self, ui: &egui::Ui) {
        let font = egui::TextStyle::Monospace.resolve(ui.style());
        let sample = ui
            .painter()
            .layout_no_wrap("MMMMMMMMMM".into(), font, egui::Color32::WHITE);
        let char_width = (sample.size().x / 10.0).max(1.0);
        let line_height = (sample.size().y + ui.spacing().item_spacing.y).max(1.0);
        let available = ui.available_size();
        let to_cells = |pixels: f32, cell: f32| (pixels / cell).floor().clamp(1.0, 1000.0) as u16;
        let size = (
            to_cells(available.x, char_width),
            to_cells(available.y, line_height),
        );
        if size != self.window_size {
            self.window_size = size;
            if let Some(connection) = &self.connection {
                let _ = connection.set_window_size(size.0, size.1);
            }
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
                if self.focus_command {
                    response.request_focus();
                    self.focus_command = false;
                }
            });
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            self.update_window_size(ui);
            egui::ScrollArea::vertical()
                .stick_to_bottom(true)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for line in &self.output {
                        ui.label(egui::RichText::new(line).monospace());
                    }
                });
        });
    }
}
