//! A tiny local Telnet "MUD" for trying the client without a real server.
//!
//! ```sh
//! cargo run --example demo_server          # listens on 127.0.0.1:4000
//! cargo run --example demo_server -- 5000  # another port
//! ```
//!
//! Then connect MUDforge to `localhost` and the port. It negotiates TTYPE,
//! NAWS, ECHO and EOR, shows a color/UTF-8 test card, asks for a "password"
//! with server echo (masked input), and echoes back commands with a prompt.
//! Commands: `colors`, `long`, `spam`, `quit`, anything else is echoed.

use std::time::Duration;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

const IAC: u8 = 255;
const WILL: u8 = 251;
const WONT: u8 = 252;
const DO: u8 = 253;
const SB: u8 = 250;
const SE: u8 = 240;
const GA: u8 = 249;
const ECHO: u8 = 1;
const TTYPE: u8 = 24;
const NAWS: u8 = 31;

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let port = std::env::args()
        .nth(1)
        .and_then(|p| p.parse::<u16>().ok())
        .unwrap_or(4000);
    let listener = TcpListener::bind(("127.0.0.1", port)).await?;
    println!("demo MUD listening on 127.0.0.1:{port} (Ctrl+C to stop)");
    loop {
        let (socket, peer) = listener.accept().await?;
        println!("{peer} connected");
        tokio::spawn(async move {
            if let Err(error) = session(socket).await {
                println!("{peer} error: {error}");
            }
            println!("{peer} disconnected");
        });
    }
}

/// Reads one line of input, logging and skipping Telnet sequences.
struct Input {
    socket: TcpStream,
    buffer: Vec<u8>,
}

impl Input {
    async fn line(&mut self) -> std::io::Result<Option<String>> {
        loop {
            if let Some(end) = self.buffer.iter().position(|&b| b == b'\n') {
                let raw: Vec<u8> = self.buffer.drain(..=end).collect();
                return Ok(Some(
                    String::from_utf8_lossy(&strip_telnet(&raw))
                        .trim_end_matches(['\r', '\n'])
                        .to_string(),
                ));
            }
            let mut chunk = [0; 1024];
            let count = self.socket.read(&mut chunk).await?;
            if count == 0 {
                return Ok(None);
            }
            log_telnet(&chunk[..count]);
            self.buffer.extend_from_slice(&chunk[..count]);
        }
    }

    async fn send(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        self.socket.write_all(bytes).await
    }

    async fn prompt(&mut self, text: &str) -> std::io::Result<()> {
        self.send(text.as_bytes()).await?;
        self.send(&[IAC, GA]).await
    }
}

async fn session(socket: TcpStream) -> std::io::Result<()> {
    let mut io = Input {
        socket,
        buffer: Vec::new(),
    };
    io.send(&[IAC, DO, TTYPE, IAC, DO, NAWS]).await?;
    io.send(&[IAC, SB, TTYPE, 1, IAC, SE]).await?;
    tokio::time::sleep(Duration::from_millis(200)).await;

    io.send(test_card().as_bytes()).await?;
    io.prompt("What is your name? ").await?;
    let Some(name) = io.line().await? else {
        return Ok(());
    };
    let name = if name.trim().is_empty() {
        "Stranger".to_string()
    } else {
        name.trim().to_string()
    };

    io.send(&[IAC, WILL, ECHO]).await?;
    io.prompt("Password (input should be hidden): ").await?;
    let Some(_password) = io.line().await? else {
        return Ok(());
    };
    io.send(&[IAC, WONT, ECHO]).await?;
    io.send(format!("\r\n\r\nWelcome, \x1b[1;36m{name}\x1b[0m!\r\n").as_bytes())
        .await?;

    loop {
        io.prompt("\x1b[32m<\x1b[1m100\x1b[22mhp \x1b[1;34m50\x1b[22mmv\x1b[32m>\x1b[0m ")
            .await?;
        let Some(command) = io.line().await? else {
            return Ok(());
        };
        let reply = match command.trim() {
            "quit" => {
                io.send(b"Goodbye!\r\n").await?;
                return Ok(());
            }
            "colors" => test_card(),
            "long" => format!(
                "{}\r\n",
                "This line is deliberately long so you can see how the client wraps text that is wider than the window. "
                    .repeat(4)
            ),
            "spam" => (1..=2000)
                .map(|n| format!("\x1b[3{}mLine {n} of 2000\x1b[0m\r\n", n % 7 + 1))
                .collect(),
            "" => String::new(),
            other => format!("You said: {other}\r\n"),
        };
        io.send(reply.as_bytes()).await?;
    }
}

fn test_card() -> String {
    let mut s = String::from("\r\n\x1b[1;33m=== MUDforge test card ===\x1b[0m\r\n\r\n");
    s += "16 colors:  ";
    for i in 0..8 {
        s += &format!("\x1b[3{i}m#{i}\x1b[0m ");
    }
    s += "\r\nBold:       ";
    for i in 0..8 {
        s += &format!("\x1b[1;3{i}m#{i}\x1b[0m ");
    }
    s += "\r\nBright:     ";
    for i in 0..8 {
        s += &format!("\x1b[9{i}m#{i}\x1b[0m ");
    }
    s += "\r\nBackground: ";
    for i in 0..8 {
        s += &format!("\x1b[4{i}m  \x1b[0m");
    }
    s += "\r\n256 colors: ";
    for i in (16..232).step_by(6) {
        s += &format!("\x1b[48;5;{i}m \x1b[0m");
    }
    s += "\r\nTruecolor:  ";
    for i in 0..36 {
        let r = 255 - i * 7;
        let b = i * 7;
        s += &format!("\x1b[48;2;{r};80;{b}m \x1b[0m");
    }
    s += "\r\nStyles:     \x1b[1mbold\x1b[0m \x1b[2mdim\x1b[0m \x1b[3mitalic\x1b[0m \x1b[4munderline\x1b[0m \x1b[9mstrike\x1b[0m \x1b[7minverse\x1b[0m \x1b[8mhidden\x1b[0m(hidden)\r\n";
    s += "UTF-8:      héllo wörld — ⚔ 🐉 ★ ♥ ☺\r\n";
    s += "Tabs:       a\tb\tc\r\n";
    s += "\r\nTry commands: colors, long, spam, quit\r\n\r\n";
    s
}

fn strip_telnet(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            IAC if bytes.get(i + 1) == Some(&SB) => {
                while i < bytes.len() && !(bytes[i] == IAC && bytes.get(i + 1) == Some(&SE)) {
                    i += 1;
                }
                i += 2;
            }
            IAC if matches!(bytes.get(i + 1), Some(251..=254)) => i += 3,
            IAC => i += 2,
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    out
}

fn log_telnet(bytes: &[u8]) {
    let mut i = 0;
    while i + 2 < bytes.len() {
        if bytes[i] == IAC && bytes[i + 1] == SB {
            let end = (i..bytes.len())
                .find(|&j| bytes[j] == SE)
                .unwrap_or(bytes.len() - 1);
            let payload = &bytes[i + 2..end.saturating_sub(1).max(i + 2)];
            match payload.first() {
                Some(&TTYPE) => println!(
                    "  client terminal type: {}",
                    String::from_utf8_lossy(&payload[2.min(payload.len())..])
                ),
                Some(&NAWS) if payload.len() >= 5 => println!(
                    "  client window size: {}x{}",
                    u16::from_be_bytes([payload[1], payload[2]]),
                    u16::from_be_bytes([payload[3], payload[4]])
                ),
                _ => {}
            }
            i = end + 1;
        } else if bytes[i] == IAC && (251..=254).contains(&bytes[i + 1]) {
            let verb = ["WILL", "WONT", "DO", "DONT"][usize::from(bytes[i + 1] - 251)];
            println!("  client: {verb} {}", bytes[i + 2]);
            i += 3;
        } else {
            i += 1;
        }
    }
}
