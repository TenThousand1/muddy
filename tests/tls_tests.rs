//! TLS connections against a local TLS server with a self-signed
//! certificate generated for the test.

use std::sync::Arc;
use std::time::Duration;

use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_rustls::TlsAcceptor;

use muddy::network::{self, NetworkEvent, TlsMode};
use muddy::telnet::TelnetConfig;

const TIMEOUT: Duration = Duration::from_secs(10);

/// A TLS acceptor with a fresh self-signed certificate for "localhost".
fn acceptor() -> TlsAcceptor {
    let generated = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    let cert: CertificateDer<'static> = generated.cert.der().clone();
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(generated.key_pair.serialize_der()));
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(vec![cert], key)
    .unwrap();
    TlsAcceptor::from(Arc::new(config))
}

fn start_client(
    port: u16,
    tls: TlsMode,
) -> (
    network::ConnectionHandle,
    mpsc::UnboundedReceiver<NetworkEvent>,
) {
    network::connect(
        &tokio::runtime::Handle::current(),
        "localhost".into(),
        port,
        tls,
        TelnetConfig::default(),
        Arc::new(|| {}),
    )
}

async fn next_significant(events: &mut mpsc::UnboundedReceiver<NetworkEvent>) -> NetworkEvent {
    loop {
        let event = tokio::time::timeout(TIMEOUT, events.recv())
            .await
            .expect("timed out waiting for event")
            .expect("event channel closed");
        if !matches!(event, NetworkEvent::Status(_)) {
            return event;
        }
    }
}

#[tokio::test]
async fn tls_with_self_signed_certificate_accepted() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let acceptor = acceptor();
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut secure = acceptor.accept(socket).await.unwrap();
        secure
            .write_all(b"Welcome, encrypted adventurer!\r\n")
            .await
            .unwrap();
        let mut received = Vec::new();
        let mut buffer = [0; 256];
        while !received.ends_with(b"\r\n") {
            let count = secure.read(&mut buffer).await.unwrap();
            assert!(count > 0, "client closed early");
            received.extend_from_slice(&buffer[..count]);
        }
        received
    });

    let (client, mut events) = start_client(port, TlsMode::AcceptAnyCertificate);
    assert_eq!(next_significant(&mut events).await, NetworkEvent::Connected);
    match next_significant(&mut events).await {
        NetworkEvent::Secure(version) => assert!(version.starts_with("TLS 1."), "{version}"),
        other => panic!("expected Secure, got {other:?}"),
    }
    let mut text = Vec::new();
    while !text.ends_with(b"\r\n") {
        match next_significant(&mut events).await {
            NetworkEvent::Data(data) => text.extend(data),
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!(text, b"Welcome, encrypted adventurer!\r\n");

    client.send_line("look").unwrap();
    let received = tokio::time::timeout(TIMEOUT, server)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(received, b"look\r\n");
}

#[tokio::test]
async fn verified_tls_rejects_self_signed_certificate() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let acceptor = acceptor();
    tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let _ = acceptor.accept(socket).await;
    });

    let (_client, mut events) = start_client(port, TlsMode::Verified);
    match next_significant(&mut events).await {
        NetworkEvent::Disconnected(reason) => {
            assert!(reason.contains("Accept any certificate"), "{reason}");
        }
        other => panic!("expected a certificate error, got {other:?}"),
    }
}

#[tokio::test]
async fn tls_against_a_plain_telnet_port_is_explained() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let _ = socket.write_all(b"Welcome to a plain MUD!\r\n").await;
        tokio::time::sleep(TIMEOUT).await;
    });

    let (_client, mut events) = start_client(port, TlsMode::AcceptAnyCertificate);
    match next_significant(&mut events).await {
        NetworkEvent::Disconnected(reason) => {
            assert!(reason.contains("does not seem to speak TLS"), "{reason}");
        }
        other => panic!("expected a TLS error, got {other:?}"),
    }
}
