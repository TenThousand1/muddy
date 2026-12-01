use eframe::egui;
use std::collections::VecDeque;
use tokio::sync::mpsc;

use crate::network::{self, ConnectionHandle, NetworkEvent};

const MAX_LINES: usize = 5000;

pub struct MudForgeApp {
    runtime: tokio::runtime::Handle,
    host: String,
    port: String,
    command: String,
    output: VecDeque<String>,
    connection: Option<ConnectionHandle>,
    events: Option<mpsc::UnboundedReceiver<NetworkEvent>>,
    connected: bool,
    status: String,
}

impl MudForgeApp {
    pub fn new(_cc: &eframe::CreationContext<'_>, runtime: tokio::runtime::Handle) -> Self {
        Self {
            runtime,
            host: "localhost".into(),
            port: "4000".into(),
            command: String::new(),
            output: VecDeque::new(),
            connection: None,
            events: None,
            connected: false,
            status: "Not connected".into(),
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
        let Ok(port) = self.port.parse::<u16>() else {
            self.status = "Port must be a number between 1 and 65535".into();
            return;
        };
        if self.host.trim().is_empty() || port == 0 {
            self.status = "Enter a host and valid port".into();
            return;
        }

        let (handle, events) = network::connect(&self.runtime, self.host.trim().to_string(), port);
        self.connection = Some(handle);
        self.events = Some(events);
        self.connected = false;
        self.output.clear();
    }

    fn send_command(&mut self) {
        let command = self.command.trim().to_string();
        if command.is_empty() {
            return;
        }
        if let Some(connection) = &self.connection {
            match connection.send_line(command.clone()) {
                Ok(()) => self.append_text(&format!("> {command}")),
                Err(error) => self.append_text(&format!("[send error] {error}")),
            }
        }
        self.command.clear();
    }

    fn poll_network(&mut self) {
        let mut received = Vec::new();
        let mut disconnected = false;
        if let Some(events) = &mut self.events {
            while let Ok(event) = events.try_recv() {
                received.push(event);
            }
        }
        for event in received {
            match event {
                NetworkEvent::Connected => {
                    self.connected = true;
                    self.status = format!("Connected to {}:{}", self.host, self.port);
                    self.append_text("[Connected]");
                }
                NetworkEvent::Disconnected(reason) => {
                    self.connected = false;
                    self.status = format!("Disconnected: {reason}");
                    self.append_text(&format!("[Disconnected: {reason}]"));
                    disconnected = true;
                }
                NetworkEvent::Data(text) => self.append_text(&text),
                NetworkEvent::Status(status) => self.status = status,
            }
        }
        if disconnected {
            self.connection = None;
        }
    }
}

impl eframe::App for MudForgeApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_network();
        egui::TopBottomPanel::top("connection_bar").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label("Host");
                ui.add_enabled(
                    !self.connected,
                    egui::TextEdit::singleline(&mut self.host).desired_width(180.0),
                );
                ui.label("Port");
                ui.add_enabled(
                    !self.connected,
                    egui::TextEdit::singleline(&mut self.port).desired_width(65.0),
                );
                if !self.connected {
                    if ui.button("Connect").clicked() {
                        self.start_connection();
                    }
                } else if ui.button("Disconnect").clicked() {
                    self.connection = None;
                    self.events = None;
                    self.connected = false;
                    self.status = "Disconnected by user".into();
                }
                ui.separator();
                ui.label(&self.status);
            });
        });

        egui::TopBottomPanel::bottom("command_bar").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label("> ");
                let response = ui.add_enabled(
                    self.connected,
                    egui::TextEdit::singleline(&mut self.command)
                        .desired_width(f32::INFINITY)
                        .hint_text("Enter a command..."),
                );
                let enter = response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if ui
                    .add_enabled(self.connected, egui::Button::new("Send"))
                    .clicked()
                    || enter
                {
                    self.send_command();
                }
            });
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            ui.heading("MUDforge");
            ui.separator();
            egui::ScrollArea::vertical()
                .stick_to_bottom(true)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for line in &self.output {
                        ui.label(egui::RichText::new(line).monospace());
                    }
                });
        });
        ctx.request_repaint_after(std::time::Duration::from_millis(50));
    }
}
