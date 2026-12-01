//! TCP connection task.
//!
//! [`connect`] spawns one Tokio task per connection. The task owns the socket
//! and a [`TelnetSession`]; the caller talks to it only through channels:
//! [`ConnectionHandle`] sends [`ClientCommand`]s in, and [`NetworkEvent`]s come
//! out. Nothing here knows about the GUI. A [`Notify`] callback lets the GUI
//! wake up when an event arrives instead of polling.

use std::{sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{
        TcpStream,
        tcp::{OwnedReadHalf, OwnedWriteHalf},
    },
    sync::mpsc,
};
use tracing::{info, warn};

use crate::protocols::gmcp::GmcpMessage;
use crate::telnet::{SessionEvent, TelnetConfig, TelnetSession};

/// How long to wait for the TCP connection before giving up.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// Events from the connection task to the client.
#[derive(Debug, Clone, PartialEq)]
pub enum NetworkEvent {
    Status(String),
    Connected,
    /// Server output bytes with Telnet removed. Text decoding (UTF-8, ANSI)
    /// is the terminal engine's job, so a character split across reads is
    /// not corrupted here.
    Data(Vec<u8>),
    /// The server marked the end of a prompt (Telnet GA/EOR).
    Prompt,
    /// Server-side echo changed; `true` means hide typed input.
    RemoteEcho(bool),
    /// MUD protocol information: one of [`SessionEvent::Compression`],
    /// `Mxp`, `Charset`, `Gmcp`, `Msdp` or `Mssp`.
    Protocol(SessionEvent),
    /// The connection ended (or never started). Always the last event.
    Disconnected(String),
}

/// Requests from the client to the connection task.
#[derive(Debug, Clone, PartialEq)]
pub enum ClientCommand {
    SendLine(String),
    SendGmcp(GmcpMessage),
    WindowSize { columns: u16, rows: u16 },
    Disconnect,
}

/// Called after every event is queued, e.g. to request a GUI repaint.
pub type Notify = Arc<dyn Fn() + Send + Sync>;

/// Sending side of a connection. Dropping it also closes the connection.
#[derive(Debug, Clone)]
pub struct ConnectionHandle {
    commands: mpsc::UnboundedSender<ClientCommand>,
}

impl ConnectionHandle {
    pub fn send_line(&self, line: impl Into<String>) -> Result<(), String> {
        self.send(ClientCommand::SendLine(line.into()))
    }

    pub fn send_gmcp(&self, message: GmcpMessage) -> Result<(), String> {
        self.send(ClientCommand::SendGmcp(message))
    }

    pub fn set_window_size(&self, columns: u16, rows: u16) -> Result<(), String> {
        self.send(ClientCommand::WindowSize { columns, rows })
    }

    pub fn disconnect(&self) {
        let _ = self.commands.send(ClientCommand::Disconnect);
    }

    fn send(&self, command: ClientCommand) -> Result<(), String> {
        self.commands
            .send(command)
            .map_err(|_| "Connection is no longer active".to_string())
    }
}

/// Starts connecting to `host:port` on `runtime`.
pub fn connect(
    runtime: &tokio::runtime::Handle,
    host: String,
    port: u16,
    config: TelnetConfig,
    notify: Notify,
) -> (ConnectionHandle, mpsc::UnboundedReceiver<NetworkEvent>) {
    let (command_tx, command_rx) = mpsc::unbounded_channel();
    let (event_tx, event_rx) = mpsc::unbounded_channel();
    let events = EventSink {
        tx: event_tx,
        notify,
    };
    runtime.spawn(run_connection(host, port, config, command_rx, events));
    (
        ConnectionHandle {
            commands: command_tx,
        },
        event_rx,
    )
}

struct EventSink {
    tx: mpsc::UnboundedSender<NetworkEvent>,
    notify: Notify,
}

impl EventSink {
    fn send(&self, event: NetworkEvent) {
        if self.tx.send(event).is_ok() {
            (self.notify)();
        }
    }
}

async fn run_connection(
    host: String,
    port: u16,
    mut config: TelnetConfig,
    mut commands: mpsc::UnboundedReceiver<ClientCommand>,
    events: EventSink,
) {
    let address = format!("{host}:{port}");
    events.send(NetworkEvent::Status(format!("Connecting to {address}...")));

    // Connect, while still honoring Disconnect and window-size updates.
    let connecting = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(&address));
    tokio::pin!(connecting);
    let stream = loop {
        tokio::select! {
            result = &mut connecting => match result {
                Ok(Ok(stream)) => break stream,
                Ok(Err(error)) => {
                    events.send(NetworkEvent::Disconnected(error.to_string()));
                    return;
                }
                Err(_) => {
                    events.send(NetworkEvent::Disconnected("Connection timed out".into()));
                    return;
                }
            },
            command = commands.recv() => match command {
                Some(ClientCommand::WindowSize { columns, rows }) => {
                    config.window_size = (columns, rows);
                }
                Some(ClientCommand::SendLine(_) | ClientCommand::SendGmcp(_)) => {
                    warn!("message dropped: not connected yet");
                }
                Some(ClientCommand::Disconnect) | None => {
                    events.send(NetworkEvent::Disconnected("Cancelled".into()));
                    return;
                }
            },
        }
    };

    info!(%address, "connected");
    if let Err(error) = stream.set_nodelay(true) {
        warn!(%error, "could not set TCP_NODELAY");
    }
    events.send(NetworkEvent::Connected);

    let (reader, writer) = stream.into_split();
    let reason = session_loop(
        reader,
        writer,
        TelnetSession::new(config),
        commands,
        &events,
    )
    .await;
    info!(%address, %reason, "disconnected");
    events.send(NetworkEvent::Disconnected(reason));
}

/// Runs until the connection ends; returns the reason.
async fn session_loop(
    mut reader: OwnedReadHalf,
    mut writer: OwnedWriteHalf,
    mut session: TelnetSession,
    mut commands: mpsc::UnboundedReceiver<ClientCommand>,
    events: &EventSink,
) -> String {
    let mut buffer = vec![0_u8; 16 * 1024];
    loop {
        tokio::select! {
            incoming = reader.read(&mut buffer) => match incoming {
                Ok(0) => return "Remote host closed the connection".into(),
                Ok(count) => {
                    let mut fatal = None;
                    for event in session.receive(&buffer[..count]) {
                        match event {
                            SessionEvent::Data(bytes) => events.send(NetworkEvent::Data(bytes)),
                            SessionEvent::Prompt => events.send(NetworkEvent::Prompt),
                            SessionEvent::RemoteEcho(on) => events.send(NetworkEvent::RemoteEcho(on)),
                            SessionEvent::OptionChanged(_) => {}
                            SessionEvent::Subnegotiation { option, data } => {
                                tracing::debug!(option, len = data.len(), "unhandled subnegotiation");
                            }
                            SessionEvent::Error(error) => fatal = Some(error),
                            protocol => {
                                tracing::debug!(?protocol, "protocol event");
                                events.send(NetworkEvent::Protocol(protocol));
                            }
                        }
                    }
                    if let Some(error) = fatal {
                        let _ = writer.write_all(&session.take_output()).await;
                        let _ = writer.shutdown().await;
                        return format!("Protocol error: {error}");
                    }
                }
                Err(error) => return error.to_string(),
            },
            command = commands.recv() => match command {
                Some(ClientCommand::SendLine(line)) => session.send_line(&line),
                Some(ClientCommand::SendGmcp(message)) => {
                    if !session.send_gmcp(&message) {
                        warn!(package = %message.package, "GMCP not enabled; message dropped");
                    }
                }
                Some(ClientCommand::WindowSize { columns, rows }) => {
                    session.set_window_size(columns, rows);
                }
                Some(ClientCommand::Disconnect) | None => {
                    let _ = writer.shutdown().await;
                    return "Disconnected by user".into();
                }
            },
        }

        let output = session.take_output();
        if !output.is_empty()
            && let Err(error) = writer.write_all(&output).await
        {
            return error.to_string();
        }
    }
}
