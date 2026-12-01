mod telnet;

use std::time::Duration;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::mpsc,
};
use tracing::{info, warn};

pub use telnet::TelnetDecoder;

#[derive(Debug)]
pub enum NetworkEvent {
    Connected,
    Disconnected(String),
    Data(String),
    Status(String),
}

#[derive(Clone)]
pub struct ConnectionHandle {
    outbound: mpsc::UnboundedSender<Vec<u8>>,
}

impl ConnectionHandle {
    pub fn send_line(&self, line: String) -> Result<(), String> {
        self.outbound
            .send(format!("{line}\r\n").into_bytes())
            .map_err(|_| "Connection is no longer active".to_string())
    }
}

pub fn connect(
    runtime: &tokio::runtime::Handle,
    host: String,
    port: u16,
) -> (ConnectionHandle, mpsc::UnboundedReceiver<NetworkEvent>) {
    let (outbound_tx, mut outbound_rx) = mpsc::unbounded_channel::<Vec<u8>>();
    let (event_tx, event_rx) = mpsc::unbounded_channel::<NetworkEvent>();

    runtime.spawn(async move {
        let address = format!("{host}:{port}");
        let _ = event_tx.send(NetworkEvent::Status(format!("Connecting to {address}...")));

        let stream = match tokio::time::timeout(Duration::from_secs(15), TcpStream::connect(&address)).await {
            Ok(Ok(stream)) => stream,
            Ok(Err(error)) => {
                let _ = event_tx.send(NetworkEvent::Disconnected(error.to_string()));
                return;
            }
            Err(_) => {
                let _ = event_tx.send(NetworkEvent::Disconnected("Connection timed out".into()));
                return;
            }
        };

        info!(%address, "Connected");
        let _ = event_tx.send(NetworkEvent::Connected);
        let (mut reader, mut writer) = stream.into_split();
        let mut decoder = TelnetDecoder::default();
        let mut buffer = [0_u8; 4096];

        loop {
            tokio::select! {
                incoming = reader.read(&mut buffer) => {
                    match incoming {
                        Ok(0) => {
                            let _ = event_tx.send(NetworkEvent::Disconnected("Remote host closed the connection".into()));
                            break;
                        }
                        Ok(count) => {
                            let (text, replies) = decoder.process(&buffer[..count]);
                            for reply in replies {
                                if let Err(error) = writer.write_all(&reply).await {
                                    warn!(%error, "Failed to send Telnet negotiation response");
                                    let _ = event_tx.send(NetworkEvent::Disconnected(error.to_string()));
                                    return;
                                }
                            }
                            if !text.is_empty() {
                                let _ = event_tx.send(NetworkEvent::Data(String::from_utf8_lossy(&text).into_owned()));
                            }
                        }
                        Err(error) => {
                            let _ = event_tx.send(NetworkEvent::Disconnected(error.to_string()));
                            break;
                        }
                    }
                }
                outgoing = outbound_rx.recv() => {
                    match outgoing {
                        Some(bytes) => {
                            if let Err(error) = writer.write_all(&bytes).await {
                                let _ = event_tx.send(NetworkEvent::Disconnected(error.to_string()));
                                break;
                            }
                        }
                        None => break,
                    }
                }
            }
        }
    });

    (
        ConnectionHandle {
            outbound: outbound_tx,
        },
        event_rx,
    )
}
