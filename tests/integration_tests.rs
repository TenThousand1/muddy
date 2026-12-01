//! End-to-end tests against a local mock Telnet server on 127.0.0.1.

use std::{sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::mpsc,
};

use muddy::network::{self, NetworkEvent};
use muddy::protocols::gmcp::GmcpMessage;
use muddy::telnet::commands::{DO, IAC, SB, SE, WILL, option, ttype};
use muddy::telnet::{SessionEvent, TelnetConfig};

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
        network::TlsMode::Off,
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
    expected.extend(b"MUDDY");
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
    let mut text = Vec::new();
    loop {
        match next_significant(&mut events).await {
            NetworkEvent::Data(data) => text.extend(data),
            NetworkEvent::Prompt => break,
            other => panic!("unexpected event {other:?}"),
        }
    }
    assert_eq!(text, b"Hello, adventurer\r\nPassword: ");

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

/// Reads from the client until `needle` has been seen.
async fn read_until(socket: &mut TcpStream, needle: &[u8]) -> Vec<u8> {
    let mut seen = Vec::new();
    let mut buffer = [0; 1024];
    while !seen.windows(needle.len()).any(|w| w == needle) {
        let count = tokio::time::timeout(TIMEOUT, socket.read(&mut buffer))
            .await
            .expect("timed out waiting for client")
            .unwrap();
        assert!(count > 0, "client closed the connection");
        seen.extend_from_slice(&buffer[..count]);
    }
    seen
}

#[tokio::test]
async fn mccp_and_gmcp_over_tcp() {
    let (listener, port) = listener().await;
    let (client, mut events) = start_client(port);
    let (mut server, _) = listener.accept().await.unwrap();
    assert_eq!(next_significant(&mut events).await, NetworkEvent::Connected);

    server
        .write_all(&[IAC, WILL, option::MCCP2, IAC, WILL, option::GMCP])
        .await
        .unwrap();
    let replies = read_until(&mut server, b"Core.Supports.Set").await;
    assert!(replies.starts_with(&[IAC, DO, option::MCCP2, IAC, DO, option::GMCP]));
    assert!(String::from_utf8_lossy(&replies).contains("Core.Hello"));

    // Start compression, then send text and GMCP inside the zlib stream.
    let mut inner = b"Compressed hello\r\n".to_vec();
    inner.extend([IAC, SB, option::GMCP]);
    inner.extend(br#"Char.Vitals {"hp":"7","maxhp":"9"}"#);
    inner.extend([IAC, SE]);
    let mut wire = vec![IAC, SB, option::MCCP2, IAC, SE];
    wire.extend(miniz_oxide::deflate::compress_to_vec_zlib(&inner, 6));
    wire.extend(b"after the stream");
    // Write in small pieces to exercise reassembly.
    for piece in wire.chunks(7) {
        server.write_all(piece).await.unwrap();
        server.flush().await.unwrap();
    }

    let mut text = Vec::new();
    let mut saw_start = false;
    let mut saw_end = false;
    let mut gmcp = None;
    while !text.ends_with(b"after the stream") {
        match next_significant(&mut events).await {
            NetworkEvent::Data(bytes) => text.extend(bytes),
            NetworkEvent::Protocol(SessionEvent::Compression(on)) => {
                if on {
                    saw_start = true;
                } else {
                    saw_end = true;
                }
            }
            NetworkEvent::Protocol(SessionEvent::Gmcp(message)) => gmcp = Some(message),
            other => panic!("unexpected event {other:?}"),
        }
    }
    assert!(saw_start && saw_end);
    assert_eq!(text, b"Compressed hello\r\nafter the stream");
    let gmcp = gmcp.expect("GMCP message");
    assert_eq!(gmcp.package, "Char.Vitals");
    assert_eq!(gmcp.data["hp"], "7");

    // The client can send GMCP too.
    client
        .send_gmcp(GmcpMessage {
            package: "Core.Ping".into(),
            data: serde_json::Value::Null,
        })
        .unwrap();
    read_until(&mut server, b"Core.Ping").await;
}

#[tokio::test]
async fn corrupt_mccp_stream_disconnects() {
    let (listener, port) = listener().await;
    let (_client, mut events) = start_client(port);
    let (mut server, _) = listener.accept().await.unwrap();
    assert_eq!(next_significant(&mut events).await, NetworkEvent::Connected);
    server.write_all(&[IAC, WILL, option::MCCP2]).await.unwrap();
    read_until(&mut server, &[IAC, DO, option::MCCP2]).await;
    server
        .write_all(&[IAC, SB, option::MCCP2, IAC, SE])
        .await
        .unwrap();
    server.write_all(b"this is not zlib").await.unwrap();
    loop {
        match next_significant(&mut events).await {
            NetworkEvent::Disconnected(reason) => {
                assert!(reason.starts_with("Protocol error"), "{reason}");
                break;
            }
            NetworkEvent::Protocol(_) => {}
            other => panic!("unexpected event {other:?}"),
        }
    }
}
