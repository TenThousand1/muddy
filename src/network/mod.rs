//! TCP connection task (plain Telnet or TLS).
//!
//! [`connect`] spawns one Tokio task per connection. The task owns the socket
//! and a [`TelnetSession`]; the caller talks to it only through channels:
//! [`ConnectionHandle`] sends [`ClientCommand`]s in, and [`NetworkEvent`]s come
//! out. Nothing here knows about the GUI. A [`Notify`] callback lets the GUI
//! wake up when an event arrives instead of polling.
//!
//! The event queue is bounded ([`EVENT_QUEUE_LEN`] events of at most
//! [`MAX_DATA_EVENT`] bytes): when the GUI falls behind, the task stops
//! reading the socket until there is room again. Server output is never
//! dropped to keep within the bound.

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

/// Most events waiting for the client. With [`MAX_DATA_EVENT`] this caps
/// queued server output at 16 MiB.
pub const EVENT_QUEUE_LEN: usize = 256;

/// Largest [`NetworkEvent::Data`]; bigger output is sent in several events.
pub const MAX_DATA_EVENT: usize = 64 * 1024;

/// How long closing the connection may take when the server is not
/// reading (a TLS close has to write).
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);

/// Disconnect reason when the user asked for it.
const USER_DISCONNECT: &str = "Disconnected by user";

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
) -> (ConnectionHandle, mpsc::Receiver<NetworkEvent>) {
    let (command_tx, command_rx) = mpsc::unbounded_channel();
    let (event_tx, event_rx) = mpsc::channel(EVENT_QUEUE_LEN);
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

/// Takes queued events for one frame: everything up to `data_budget` bytes
/// of [`NetworkEvent::Data`] (other events are free). Returns the events
/// and whether it stopped at the budget, so more may be waiting.
pub fn take_events(
    events: &mut mpsc::Receiver<NetworkEvent>,
    data_budget: usize,
) -> (Vec<NetworkEvent>, bool) {
    let mut taken = Vec::new();
    let mut bytes = 0;
    while bytes < data_budget {
        let Ok(event) = events.try_recv() else {
            return (taken, false);
        };
        if let NetworkEvent::Data(data) = &event {
            bytes += data.len();
        }
        taken.push(event);
    }
    (taken, true)
}

struct EventSink {
    tx: mpsc::Sender<NetworkEvent>,
    notify: Notify,
}

impl EventSink {
    /// Queues an event, waiting while the queue is full. Returns false if
    /// the client has gone (dropped its receiver).
    async fn send(&self, event: NetworkEvent) -> bool {
        let sent = self.tx.send(event).await.is_ok();
        if sent {
            (self.notify)();
        }
        sent
    }

    /// Queues server output in pieces of at most [`MAX_DATA_EVENT`] bytes.
    async fn send_data(&self, bytes: Vec<u8>) -> bool {
        if bytes.len() <= MAX_DATA_EVENT {
            return self.send(NetworkEvent::Data(bytes)).await;
        }
        for chunk in bytes.chunks(MAX_DATA_EVENT) {
            if !self.send(NetworkEvent::Data(chunk.to_vec())).await {
                return false;
            }
        }
        true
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
    if !events
        .send(NetworkEvent::Status(format!("Connecting to {address}...")))
        .await
    {
        return;
    }

    // Connect, while still honoring Disconnect and window-size updates.
    let connecting = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(&address));
    tokio::pin!(connecting);
    let stream = loop {
        tokio::select! {
            result = &mut connecting => match result {
                Ok(Ok(stream)) => break stream,
                Ok(Err(error)) => {
                    events.send(NetworkEvent::Disconnected(describe_connect_error(&error, &address))).await;
                    return;
                }
                Err(_) => {
                    events.send(NetworkEvent::Disconnected(timeout_message(&address))).await;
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
                    events.send(NetworkEvent::Disconnected("Cancelled".into())).await;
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
                events.send(NetworkEvent::Disconnected(reason)).await;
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
        if !events.send(NetworkEvent::Connected).await
            || !events.send(NetworkEvent::Secure(version)).await
        {
            return;
        }
        let (reader, writer) = tokio::io::split(secure);
        session_loop(reader, writer, session, commands, &events).await
    } else {
        if !events.send(NetworkEvent::Connected).await {
            return;
        }
        let (reader, writer) = stream.into_split();
        session_loop(reader, writer, session, commands, &events).await
    };
    info!(%address, %reason, "disconnected");
    events.send(NetworkEvent::Disconnected(reason)).await;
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
                        // Waits while the client's queue is full, so a slow
                        // client slows down reading instead of losing output.
                        let delivered = match event {
                            SessionEvent::Data(bytes) => events.send_data(bytes).await,
                            SessionEvent::Prompt => events.send(NetworkEvent::Prompt).await,
                            SessionEvent::RemoteEcho(on) => {
                                events.send(NetworkEvent::RemoteEcho(on)).await
                            }
                            SessionEvent::OptionChanged(_) => true,
                            SessionEvent::Subnegotiation { option, data } => {
                                tracing::debug!(option, len = data.len(), "unhandled subnegotiation");
                                true
                            }
                            SessionEvent::Error(error) => {
                                fatal = Some(error);
                                true
                            }
                            protocol => {
                                tracing::debug!(?protocol, "protocol event");
                                events.send(NetworkEvent::Protocol(protocol)).await
                            }
                        };
                        if !delivered {
                            close(&mut writer, &[]).await;
                            return "Client closed the connection".into();
                        }
                    }
                    if let Some(error) = fatal {
                        let output = session.take_output();
                        close(&mut writer, &output).await;
                        return format!("Protocol error: {error}");
                    }
                }
                Err(error) => return error.to_string(),
            },
            command = commands.recv() => match command {
                Some(ClientCommand::Disconnect) | None => {
                    close(&mut writer, &[]).await;
                    return USER_DISCONNECT.into();
                }
                Some(command) => apply_command(&mut session, command),
            },
        }

        // Commands that arrive during a slow write queue more output, so
        // keep writing until nothing is left.
        loop {
            let output = session.take_output();
            if output.is_empty() {
                break;
            }
            if let Err(reason) =
                write_or_disconnect(&mut writer, &output, &mut session, &mut commands).await
            {
                return reason;
            }
        }
    }
}

/// Carries out a command other than Disconnect (callers handle that).
fn apply_command(session: &mut TelnetSession, command: ClientCommand) {
    match command {
        ClientCommand::SendLine(line) => session.send_line(&line),
        ClientCommand::SendGmcp(message) => {
            if !session.send_gmcp(&message) {
                warn!(package = %message.package, "GMCP not enabled; message dropped");
            }
        }
        ClientCommand::WindowSize { columns, rows } => session.set_window_size(columns, rows),
        ClientCommand::Disconnect => {}
    }
}

/// Writes `data`, still taking commands while the server is slow to read:
/// Disconnect (or a dropped handle) gives up on the write, anything else is
/// queued in `session` for the next write. Returns the disconnect reason.
async fn write_or_disconnect<W>(
    writer: &mut W,
    data: &[u8],
    session: &mut TelnetSession,
    commands: &mut mpsc::UnboundedReceiver<ClientCommand>,
) -> Result<(), String>
where
    W: AsyncWrite + Unpin,
{
    let result = {
        // Pinned once, so a command arriving mid-write does not restart it.
        let write = writer.write_all(data);
        tokio::pin!(write);
        loop {
            tokio::select! {
                result = &mut write => break result.map_err(|error| error.to_string()),
                command = commands.recv() => match command {
                    Some(ClientCommand::Disconnect) | None => break Err(USER_DISCONNECT.to_string()),
                    Some(command) => apply_command(session, command),
                },
            }
        }
    };
    if matches!(&result, Err(reason) if reason == USER_DISCONNECT) {
        close(writer, &[]).await;
    }
    result
}

/// Sends any last bytes and shuts the connection down, giving up after
/// [`CLOSE_TIMEOUT`] if the server is not reading.
async fn close<W: AsyncWrite + Unpin>(writer: &mut W, last: &[u8]) {
    let _ = tokio::time::timeout(CLOSE_TIMEOUT, async {
        if !last.is_empty() {
            let _ = writer.write_all(last).await;
        }
        let _ = writer.shutdown().await;
    })
    .await;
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
        let message = timeout_message("mud.example.com:2000");
        assert!(message.contains("mud.example.com:2000"));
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

    // --- Event queue and slow peers -------------------------------------

    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    const WAIT: Duration = Duration::from_secs(5);

    fn sink(len: usize) -> (EventSink, mpsc::Receiver<NetworkEvent>) {
        let (tx, rx) = mpsc::channel(len);
        let notify: Notify = Arc::new(|| {});
        (EventSink { tx, notify }, rx)
    }

    /// Runs `session_loop` on one end of an in-memory pipe; the other end
    /// plays the server.
    fn start_loop(
        pipe_size: usize,
        queue_len: usize,
    ) -> (
        tokio::io::DuplexStream,
        mpsc::UnboundedSender<ClientCommand>,
        mpsc::Receiver<NetworkEvent>,
        tokio::task::JoinHandle<String>,
    ) {
        let (client, server) = tokio::io::duplex(pipe_size);
        let (reader, writer) = tokio::io::split(client);
        let (events, rx) = sink(queue_len);
        let (commands, command_rx) = mpsc::unbounded_channel();
        let task = tokio::spawn(async move {
            session_loop(
                reader,
                writer,
                TelnetSession::default(),
                command_rx,
                &events,
            )
            .await
        });
        (server, commands, rx, task)
    }

    /// Plain text with no Telnet bytes in it.
    fn text(len: usize) -> Vec<u8> {
        (0..len).map(|i| b'a' + (i % 26) as u8).collect()
    }

    async fn collect_data(rx: &mut mpsc::Receiver<NetworkEvent>, len: usize) -> Vec<u8> {
        let mut out = Vec::new();
        while out.len() < len {
            match tokio::time::timeout(WAIT, rx.recv())
                .await
                .expect("timed out")
            {
                Some(NetworkEvent::Data(data)) => {
                    assert!(data.len() <= MAX_DATA_EVENT);
                    out.extend(data);
                }
                Some(_) => {}
                None => panic!("event channel closed early"),
            }
        }
        out
    }

    #[tokio::test]
    async fn slow_client_gets_backpressure_and_every_byte_in_order() {
        let (mut server, _commands, mut rx, task) = start_loop(64 * 1024, EVENT_QUEUE_LEN);
        let sent = text(8 * 1024 * 1024);
        let payload = sent.clone();
        let writing = tokio::spawn(async move {
            server.write_all(&payload).await.unwrap();
            server
        });

        // The client is not reading events: the queue fills up and stays
        // at its bound, and the server cannot finish writing.
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(rx.len(), EVENT_QUEUE_LEN);
        assert!(!writing.is_finished(), "reading should have paused");

        // Once the client catches up, everything arrives in order.
        assert_eq!(collect_data(&mut rx, sent.len()).await, sent);
        drop(writing.await.unwrap());
        let reason = tokio::time::timeout(WAIT, task).await.unwrap().unwrap();
        assert_eq!(reason, "Remote host closed the connection");
    }

    #[tokio::test]
    async fn dropped_receiver_ends_the_connection() {
        let (mut server, _commands, rx, task) = start_loop(64 * 1024, 4);
        let flood = tokio::spawn(async move {
            let chunk = text(16 * 1024);
            while server.write_all(&chunk).await.is_ok() {}
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        drop(rx);
        let reason = tokio::time::timeout(WAIT, task).await.unwrap().unwrap();
        assert_eq!(reason, "Client closed the connection");
        flood.abort();
    }

    #[tokio::test]
    async fn disconnect_works_while_the_server_is_not_reading() {
        let (_server, commands, _rx, task) = start_loop(1024, EVENT_QUEUE_LEN);
        // Far more than the pipe holds: the write blocks.
        commands
            .send(ClientCommand::SendLine("x".repeat(1024 * 1024)))
            .unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!task.is_finished());
        commands.send(ClientCommand::Disconnect).unwrap();
        let reason = tokio::time::timeout(WAIT, task)
            .await
            .expect("disconnect ignored during a blocked write")
            .unwrap();
        assert_eq!(reason, USER_DISCONNECT);
    }

    #[tokio::test]
    async fn dropping_the_handle_works_while_the_server_is_not_reading() {
        let (_server, commands, _rx, task) = start_loop(1024, EVENT_QUEUE_LEN);
        commands
            .send(ClientCommand::SendLine("x".repeat(1024 * 1024)))
            .unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        drop(commands);
        let reason = tokio::time::timeout(WAIT, task).await.unwrap().unwrap();
        assert_eq!(reason, USER_DISCONNECT);
    }

    #[tokio::test]
    async fn lines_typed_during_a_slow_write_are_sent() {
        let (mut server, commands, _rx, task) = start_loop(1024, EVENT_QUEUE_LEN);
        let big = "x".repeat(100 * 1024);
        commands.send(ClientCommand::SendLine(big.clone())).unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        commands
            .send(ClientCommand::SendLine("after".into()))
            .unwrap();

        let expected = format!("{big}\r\nafter\r\n").into_bytes();
        let mut received = vec![0; expected.len()];
        tokio::time::timeout(WAIT, server.read_exact(&mut received))
            .await
            .expect("queued line was not sent")
            .unwrap();
        assert_eq!(received, expected);
        drop(commands);
        tokio::time::timeout(WAIT, task).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn large_mccp_output_is_split_into_bounded_events() {
        use crate::telnet::commands::{IAC, SB, SE, WILL, option};
        let (mut server, _commands, mut rx, _task) = start_loop(64 * 1024, EVENT_QUEUE_LEN);
        let plain = text(1024 * 1024);
        let mut input = vec![IAC, WILL, option::MCCP2, IAC, SB, option::MCCP2, IAC, SE];
        input.extend(miniz_oxide::deflate::compress_to_vec_zlib(&plain, 6));
        server.write_all(&input).await.unwrap();
        // collect_data checks each event is at most MAX_DATA_EVENT.
        assert_eq!(collect_data(&mut rx, plain.len()).await, plain);
    }

    #[tokio::test]
    async fn take_events_stops_at_the_data_budget() {
        let (tx, mut rx) = mpsc::channel(16);
        for _ in 0..5 {
            tx.send(NetworkEvent::Data(vec![b'a'; 100])).await.unwrap();
        }
        tx.send(NetworkEvent::Prompt).await.unwrap();

        let (first, more) = take_events(&mut rx, 250);
        assert_eq!(first.len(), 3, "stops once 250 bytes are reached");
        assert!(more);
        let (rest, more) = take_events(&mut rx, 250);
        assert_eq!(rest.len(), 3);
        assert_eq!(rest[2], NetworkEvent::Prompt);
        assert!(!more);

        // Events without data never use up the budget.
        for _ in 0..10 {
            tx.send(NetworkEvent::Prompt).await.unwrap();
        }
        tx.send(NetworkEvent::Disconnected("bye".into()))
            .await
            .unwrap();
        let (taken, more) = take_events(&mut rx, 1);
        assert_eq!(taken.len(), 11);
        assert!(!more);
    }
}
