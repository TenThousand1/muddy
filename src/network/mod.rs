//! TCP connection task (plain Telnet or TLS).
//!
//! [`connect`] spawns one Tokio task per connection. The task owns the socket
//! and a [`TelnetSession`]; the caller talks to it only through channels:
//! [`ConnectionHandle`] sends [`ClientCommand`]s in, and [`NetworkEvent`]s come
//! out. Nothing here knows about the GUI. A [`Notify`] callback lets the GUI
//! wake up when an event arrives instead of polling.

pub mod tls;

use std::{sync::Arc, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpStream,
    sync::mpsc,
};
use tracing::{info, warn};

pub use tls::TlsMode;

use crate::protocols::gmcp::GmcpMessage;
use crate::telnet::{SessionEvent, TelnetConfig, TelnetSession};

/// How long to wait for the TCP connection before giving up.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// Events from the connection task to the client.
#[derive(Debug, Clone, PartialEq)]
pub enum NetworkEvent {
    Status(String),
    Connected,
    /// The connection is encrypted; describes the TLS version, e.g.
    /// "TLS 1.3". Sent right after `Connected` for TLS connections.
    Secure(String),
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

/// Starts connecting to `host:port` on `runtime`, encrypted if `tls` asks
/// for it.
pub fn connect(
    runtime: &tokio::runtime::Handle,
    host: String,
    port: u16,
    tls: TlsMode,
    config: TelnetConfig,
    notify: Notify,
) -> (ConnectionHandle, mpsc::UnboundedReceiver<NetworkEvent>) {
    let (command_tx, command_rx) = mpsc::unbounded_channel();
    let (event_tx, event_rx) = mpsc::unbounded_channel();
    let events = EventSink {
        tx: event_tx,
        notify,
    };
    runtime.spawn(run_connection(host, port, tls, config, command_rx, events));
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
    tls: TlsMode,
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
                    events.send(NetworkEvent::Disconnected(describe_connect_error(&error, &address)));
                    return;
                }
                Err(_) => {
                    events.send(NetworkEvent::Disconnected(timeout_message(&address)));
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

    let session = TelnetSession::new(config);
    let reason = if tls.is_tls() {
        let secure = match tls_handshake(stream, &host, &address, tls).await {
            Ok(secure) => secure,
            Err(reason) => {
                events.send(NetworkEvent::Disconnected(reason));
                return;
            }
        };
        let (_, connection) = secure.get_ref();
        let version = connection
            .protocol_version()
            .and_then(|v| v.as_str())
            .unwrap_or("TLS")
            .replace('_', " ")
            .replace("TLSv1 ", "TLS 1.")
            .replace("TLSv1", "TLS 1");
        info!(%address, %version, "TLS established");
        events.send(NetworkEvent::Connected);
        events.send(NetworkEvent::Secure(version));
        let (reader, writer) = tokio::io::split(secure);
        session_loop(reader, writer, session, commands, &events).await
    } else {
        events.send(NetworkEvent::Connected);
        let (reader, writer) = stream.into_split();
        session_loop(reader, writer, session, commands, &events).await
    };
    info!(%address, %reason, "disconnected");
    events.send(NetworkEvent::Disconnected(reason));
}

/// Performs the TLS handshake, with a timeout and readable errors.
async fn tls_handshake(
    stream: TcpStream,
    host: &str,
    address: &str,
    mode: TlsMode,
) -> Result<tokio_rustls::client::TlsStream<TcpStream>, String> {
    let connector = tls::connector(mode)?;
    let name = tls::server_name(host)?;
    match tokio::time::timeout(CONNECT_TIMEOUT, connector.connect(name, stream)).await {
        Ok(Ok(secure)) => Ok(secure),
        Ok(Err(error)) => Err(tls::describe_handshake_error(&error, address)),
        Err(_) => Err(tls::handshake_timeout_message(
            address,
            CONNECT_TIMEOUT.as_secs(),
        )),
    }
}

/// Runs until the connection ends; returns the reason.
async fn session_loop<R, W>(
    mut reader: R,
    mut writer: W,
    mut session: TelnetSession,
    mut commands: mpsc::UnboundedReceiver<ClientCommand>,
    events: &EventSink,
) -> String
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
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

/// Explains a connect timeout. A firewall that drops packets (common on
/// work networks for ports other than 23/80/443) looks exactly like this.
fn timeout_message(address: &str) -> String {
    format!(
        "Connection timed out: no answer from {address} within {} seconds. \
         The port may be blocked by a firewall or proxy on your network \
         (common for ports other than 23, 80 and 443), or the server may be down.",
        CONNECT_TIMEOUT.as_secs()
    )
}

/// Turns a failed connect into a message that says what is likely wrong.
fn describe_connect_error(error: &std::io::Error, address: &str) -> String {
    use std::io::ErrorKind;
    let detail = error.to_string();
    let lower = detail.to_ascii_lowercase();
    let host = address.rsplit_once(':').map_or(address, |(host, _)| host);
    match error.kind() {
        ErrorKind::ConnectionRefused => format!(
            "Connection refused by {address}: the server is reachable but nothing is \
             accepting connections on that port. Check the port number, or the game \
             may be down. ({detail})"
        ),
        ErrorKind::TimedOut => timeout_message(address),
        ErrorKind::NetworkUnreachable | ErrorKind::HostUnreachable => format!(
            "Cannot reach {address}: no network route. Check your internet connection. ({detail})"
        ),
        ErrorKind::PermissionDenied => format!(
            "Connection to {address} was blocked on this computer (firewall or security \
             software). ({detail})"
        ),
        _ if lower.contains("no such host")
            || lower.contains("lookup")
            || lower.contains("name or service not known")
            || lower.contains("nodename nor servname") =>
        {
            format!("Unknown host \"{host}\": check the spelling of the address. ({detail})")
        }
        _ => format!("Could not connect to {address}: {detail}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Error, ErrorKind};

    #[test]
    fn timeout_mentions_firewall_and_address() {
        let message = timeout_message("havenmud.net:2000");
        assert!(message.contains("havenmud.net:2000"));
        assert!(message.contains("15 seconds"));
        assert!(message.contains("firewall or proxy"));
        assert_eq!(
            describe_connect_error(&Error::from(ErrorKind::TimedOut), "x:1"),
            timeout_message("x:1")
        );
    }

    #[test]
    fn refused_and_unreachable() {
        let refused = describe_connect_error(&Error::from(ErrorKind::ConnectionRefused), "h:4000");
        assert!(refused.starts_with("Connection refused by h:4000"));
        assert!(refused.contains("Check the port number"));
        let unreachable =
            describe_connect_error(&Error::from(ErrorKind::NetworkUnreachable), "h:23");
        assert!(unreachable.contains("Check your internet connection"));
    }

    #[test]
    fn unknown_host() {
        let windows = Error::other("No such host is known. (os error 11001)");
        assert!(
            describe_connect_error(&windows, "nope.invalid:23")
                .starts_with("Unknown host \"nope.invalid\"")
        );
        let linux = Error::other("failed to lookup address information: Name or service not known");
        assert!(describe_connect_error(&linux, "nope.invalid:23").starts_with("Unknown host"));
    }

    #[test]
    fn other_errors_keep_detail() {
        let other = Error::other("something odd");
        assert_eq!(
            describe_connect_error(&other, "h:1"),
            "Could not connect to h:1: something odd"
        );
    }
}
