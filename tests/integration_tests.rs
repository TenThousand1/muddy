//! End-to-end tests against a local mock Telnet server on 127.0.0.1.

use std::{sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::mpsc,
};

use mudforge::network::{self, NetworkEvent};
use mudforge::telnet::TelnetConfig;
use mudforge::telnet::commands::{DO, IAC, SB, SE, WILL, option, ttype};

const TIMEOUT: Duration = Duration::from_secs(5);

async fn listener() -> (TcpListener, u16) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    (listener, port)
}

fn start_client(
    port: u16,
) -> (
    network::ConnectionHandle,
    mpsc::UnboundedReceiver<NetworkEvent>,
) {
    network::connect(
        &tokio::runtime::Handle::current(),
        "127.0.0.1".into(),
        port,
        TelnetConfig::default(),
        Arc::new(|| {}),
    )
}

async fn next_event(events: &mut mpsc::UnboundedReceiver<NetworkEvent>) -> NetworkEvent {
    tokio::time::timeout(TIMEOUT, events.recv())
        .await
        .expect("timed out waiting for event")
        .expect("event channel closed")
}

/// Skips status messages.
async fn next_significant(events: &mut mpsc::UnboundedReceiver<NetworkEvent>) -> NetworkEvent {
    loop {
        match next_event(events).await {
            NetworkEvent::Status(_) => continue,
            event => return event,
        }
    }
}

async fn read_exact(socket: &mut TcpStream, len: usize) -> Vec<u8> {
    let mut buffer = vec![0; len];
    tokio::time::timeout(TIMEOUT, socket.read_exact(&mut buffer))
        .await
        .expect("timed out reading from client")
        .unwrap();
    buffer
}

#[tokio::test]
async fn negotiates_text_and_commands_end_to_end() {
    let (listener, port) = listener().await;
    let (client, mut events) = start_client(port);
    let (mut server, _) = listener.accept().await.unwrap();
    assert_eq!(next_significant(&mut events).await, NetworkEvent::Connected);

    // Negotiation split awkwardly across writes.
    server.write_all(&[IAC, DO]).await.unwrap();
    server.flush().await.unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    server
        .write_all(&[option::TTYPE, IAC, SB, option::TTYPE, ttype::SEND, IAC])
        .await
        .unwrap();
    server.flush().await.unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    server.write_all(&[SE]).await.unwrap();

    let mut expected = vec![IAC, WILL, option::TTYPE, IAC, SB, option::TTYPE, ttype::IS];
    expected.extend(b"MUDFORGE");
    expected.extend([IAC, SE]);
    assert_eq!(read_exact(&mut server, expected.len()).await, expected);

    // Server echo on: client reports it.
    server.write_all(&[IAC, WILL, option::ECHO]).await.unwrap();
    assert_eq!(
        read_exact(&mut server, 3).await,
        vec![IAC, DO, option::ECHO]
    );
    assert_eq!(
        next_significant(&mut events).await,
        NetworkEvent::RemoteEcho(true)
    );

    // Text with an escaped IAC… then a prompt.
    server
        .write_all(b"Hello, adventurer\r\nPassword: \xff\xf9")
        .await
        .unwrap();
    let mut text = String::new();
    loop {
        match next_significant(&mut events).await {
            NetworkEvent::Data(data) => text.push_str(&data),
            NetworkEvent::Prompt => break,
            other => panic!("unexpected event {other:?}"),
        }
    }
    assert_eq!(text, "Hello, adventurer\r\nPassword: ");

    // Commands from the client are CR LF terminated.
    client.send_line("secret").unwrap();
    assert_eq!(read_exact(&mut server, 8).await, b"secret\r\n");

    // Window size changes are reported once NAWS is enabled.
    server.write_all(&[IAC, DO, option::NAWS]).await.unwrap();
    assert_eq!(
        read_exact(&mut server, 12).await,
        vec![
            IAC,
            WILL,
            option::NAWS,
            IAC,
            SB,
            option::NAWS,
            0,
            80,
            0,
            24,
            IAC,
            SE
        ]
    );
    client.set_window_size(132, 43).unwrap();
    assert_eq!(
        read_exact(&mut server, 9).await,
        vec![IAC, SB, option::NAWS, 0, 132, 0, 43, IAC, SE]
    );

    // Server closes: client reports disconnect.
    drop(server);
    assert!(matches!(
        next_significant(&mut events).await,
        NetworkEvent::Disconnected(_)
    ));
}

#[tokio::test]
async fn user_disconnect_closes_socket() {
    let (listener, port) = listener().await;
    let (client, mut events) = start_client(port);
    let (mut server, _) = listener.accept().await.unwrap();
    assert_eq!(next_significant(&mut events).await, NetworkEvent::Connected);

    client.disconnect();
    assert_eq!(
        next_significant(&mut events).await,
        NetworkEvent::Disconnected("Disconnected by user".into())
    );
    let mut buffer = [0; 1];
    let read = tokio::time::timeout(TIMEOUT, server.read(&mut buffer))
        .await
        .expect("socket not closed");
    assert_eq!(read.unwrap(), 0);
}

#[tokio::test]
async fn dropping_the_handle_closes_socket() {
    let (listener, port) = listener().await;
    let (client, mut events) = start_client(port);
    let (mut server, _) = listener.accept().await.unwrap();
    assert_eq!(next_significant(&mut events).await, NetworkEvent::Connected);

    drop(client);
    let mut buffer = [0; 1];
    let read = tokio::time::timeout(TIMEOUT, server.read(&mut buffer))
        .await
        .expect("socket not closed");
    assert_eq!(read.unwrap(), 0);
}

#[tokio::test]
async fn connection_refused_is_reported() {
    // Bind then drop to get a port that is (almost certainly) closed.
    let (listener, port) = listener().await;
    drop(listener);
    let (_client, mut events) = start_client(port);
    assert!(matches!(
        next_significant(&mut events).await,
        NetworkEvent::Disconnected(_)
    ));
}
