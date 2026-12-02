//! A tiny local Telnet "MUD" for trying the client without a real server.
//!
//! ```sh
//! cargo run --example demo_server                # listens on 127.0.0.1:4000
//! cargo run --example demo_server -- 5000        # another port
//! cargo run --example demo_server -- 4443 --tls  # TLS, self-signed certificate
//! ```
//!
//! With `--tls`, connect with TLS ticked and "Accept any certificate" set in
//! the profile (the certificate is generated at start-up and self-signed).
//!
//! Connect Muddy to `localhost` and the port. The server negotiates
//! TTYPE, NAWS, ECHO, EOR, CHARSET, MCCP2 (compresses everything after
//! that), GMCP (Char.Vitals, Room.Info), MSDP, MSSP and MXP (clickable exits
//! and items). It logs what the client negotiates.
//!
//! Commands: `look`, `n`/`s`/`e`/`w`/`u`/`d` (or full names: eight rooms to
//! map), `colors`, `mxp`, `latin1`, `hit`, `heal`, `long`, `spam`, `quit`;
//! anything else is echoed.

use std::sync::Arc;
use std::time::Duration;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpListener,
};

/// A plain or TLS connection.
trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}

use miniz_oxide::deflate::core::{CompressorOxide, create_comp_flags_from_zip_params};
use miniz_oxide::deflate::stream::deflate;
use miniz_oxide::{MZFlush, MZStatus};

const IAC: u8 = 255;
const DONT: u8 = 254;
const DO: u8 = 253;
const WONT: u8 = 252;
const WILL: u8 = 251;
const SB: u8 = 250;
const GA: u8 = 249;
const SE: u8 = 240;
const ECHO: u8 = 1;
const TTYPE: u8 = 24;
const NAWS: u8 = 31;
const CHARSET: u8 = 42;
const MSDP: u8 = 69;
const MSSP: u8 = 70;
const MCCP2: u8 = 86;
const MXP: u8 = 91;
const GMCP: u8 = 201;

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let tls = args.iter().any(|a| a == "--tls");
    let port = args
        .iter()
        .find_map(|p| p.parse::<u16>().ok())
        .unwrap_or(4000);
    let acceptor = tls.then(tls_acceptor);
    let listener = TcpListener::bind(("127.0.0.1", port)).await?;
    println!(
        "demo MUD listening on 127.0.0.1:{port}{} (Ctrl+C to stop)",
        if tls { " with TLS (self-signed)" } else { "" }
    );
    loop {
        let (socket, peer) = listener.accept().await?;
        println!("{peer} connected");
        let acceptor = acceptor.clone();
        tokio::spawn(async move {
            let stream: Box<dyn Stream> = match acceptor {
                None => Box::new(socket),
                Some(acceptor) => match acceptor.accept(socket).await {
                    Ok(secure) => {
                        println!("  tls: handshake complete");
                        Box::new(secure)
                    }
                    Err(error) => {
                        println!("{peer} TLS handshake failed: {error}");
                        return;
                    }
                },
            };
            if let Err(error) = session(stream).await {
                println!("{peer} error: {error}");
            }
            println!("{peer} disconnected");
        });
    }
}

/// A TLS acceptor with a fresh self-signed certificate for localhost.
fn tls_acceptor() -> tokio_rustls::TlsAcceptor {
    use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
    let generated =
        rcgen::generate_simple_self_signed(vec!["localhost".to_string(), "127.0.0.1".to_string()])
            .expect("generate certificate");
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(generated.key_pair.serialize_der()));
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .expect("TLS versions")
    .with_no_client_auth()
    .with_single_cert(vec![generated.cert.der().clone()], key)
    .expect("certificate");
    tokio_rustls::TlsAcceptor::from(Arc::new(config))
}

/// What the client agreed to.
#[derive(Default)]
struct Agreed {
    mccp: bool,
    gmcp: bool,
    msdp: bool,
    mssp: bool,
    mxp: bool,
    charset: bool,
}

struct Conn {
    socket: Box<dyn Stream>,
    /// Telnet-stripped input waiting to become lines.
    input: Vec<u8>,
    /// Raw input that may end in a partial Telnet sequence.
    raw: Vec<u8>,
    agreed: Agreed,
    compressor: Option<Box<CompressorOxide>>,
    hp: i32,
    /// Room number the player is in.
    room: u32,
}

impl Conn {
    /// Sends bytes, compressed once MCCP is on.
    async fn send(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        match &mut self.compressor {
            None => self.socket.write_all(bytes).await,
            Some(compressor) => {
                let mut out = vec![0; bytes.len() + 1024];
                let mut consumed = 0;
                let mut written = 0;
                loop {
                    let result = deflate(
                        compressor,
                        &bytes[consumed..],
                        &mut out[written..],
                        MZFlush::Sync,
                    );
                    consumed += result.bytes_consumed;
                    written += result.bytes_written;
                    match result.status {
                        Ok(MZStatus::Ok) if consumed < bytes.len() || written == out.len() => {
                            out.resize(out.len() * 2, 0);
                        }
                        Ok(_) => break,
                        Err(error) => {
                            return Err(std::io::Error::other(format!("{error:?}")));
                        }
                    }
                }
                self.socket.write_all(&out[..written]).await
            }
        }
    }

    async fn text(&mut self, text: &str) -> std::io::Result<()> {
        self.send(text.replace('\n', "\r\n").as_bytes()).await
    }

    async fn sb(&mut self, option: u8, payload: &[u8]) -> std::io::Result<()> {
        let mut out = vec![IAC, SB, option];
        for &b in payload {
            out.push(b);
            if b == IAC {
                out.push(IAC);
            }
        }
        out.extend([IAC, SE]);
        self.send(&out).await
    }

    async fn prompt(&mut self, text: &str) -> std::io::Result<()> {
        self.send(text.as_bytes()).await?;
        self.send(&[IAC, GA]).await
    }

    async fn gmcp(&mut self, package: &str, json: &str) -> std::io::Result<()> {
        if self.agreed.gmcp {
            self.sb(GMCP, format!("{package} {json}").as_bytes())
                .await?;
        }
        Ok(())
    }

    async fn vitals(&mut self) -> std::io::Result<()> {
        let hp = self.hp;
        self.gmcp(
            "Char.Vitals",
            &format!(r#"{{"hp":"{hp}","maxhp":"100","mp":"42","maxmp":"60"}}"#),
        )
        .await?;
        if self.agreed.msdp {
            let mut payload = msdp_var("HEALTH", &hp.to_string());
            payload.extend(msdp_var("HEALTH_MAX", "100"));
            self.sb(MSDP, &payload).await?;
        }
        Ok(())
    }

    /// Reads until a full line arrives, handling Telnet from the client.
    async fn line(&mut self) -> std::io::Result<Option<String>> {
        loop {
            if let Some(end) = self.input.iter().position(|&b| b == b'\n') {
                let raw: Vec<u8> = self.input.drain(..=end).collect();
                return Ok(Some(
                    String::from_utf8_lossy(&raw)
                        .trim_end_matches(['\r', '\n'])
                        .to_string(),
                ));
            }
            if !self.read_some().await? {
                return Ok(None);
            }
        }
    }

    /// Reads one chunk and processes Telnet in it. Returns false at EOF.
    async fn read_some(&mut self) -> std::io::Result<bool> {
        let mut chunk = [0; 4096];
        let count = self.socket.read(&mut chunk).await?;
        if count == 0 {
            return Ok(false);
        }
        self.raw.extend_from_slice(&chunk[..count]);
        self.process_telnet().await?;
        Ok(true)
    }

    async fn process_telnet(&mut self) -> std::io::Result<()> {
        let mut i = 0;
        let raw = std::mem::take(&mut self.raw);
        while i < raw.len() {
            if raw[i] != IAC {
                self.input.push(raw[i]);
                i += 1;
                continue;
            }
            let Some(&command) = raw.get(i + 1) else {
                break;
            };
            match command {
                IAC => {
                    self.input.push(IAC);
                    i += 2;
                }
                WILL | WONT | DO | DONT => {
                    let Some(&option) = raw.get(i + 2) else { break };
                    self.negotiated(command, option).await?;
                    i += 3;
                }
                SB => {
                    let end = (i + 2..raw.len().saturating_sub(1))
                        .find(|&j| raw[j] == IAC && raw[j + 1] == SE);
                    let Some(end) = end else { break };
                    self.subnegotiation(&raw[i + 2..end]).await?;
                    i = end + 2;
                }
                _ => i += 2,
            }
        }
        self.raw = raw[i..].to_vec();
        Ok(())
    }

    async fn negotiated(&mut self, verb: u8, option: u8) -> std::io::Result<()> {
        let name = ["WILL", "WONT", "DO", "DONT"][usize::from(verb - WILL)];
        println!("  client: {name} {}", option_name(option));
        let yes = verb == DO || verb == WILL;
        match option {
            MCCP2 => self.agreed.mccp = yes,
            GMCP => self.agreed.gmcp = yes,
            MSDP => self.agreed.msdp = yes,
            MSSP => {
                self.agreed.mssp = yes;
                if yes {
                    let mut payload = mssp_var("NAME", "Muddy Demo");
                    payload.extend(mssp_var("CODEBASE", "examples/demo_server.rs"));
                    payload.extend(mssp_var("PLAYERS", "1"));
                    self.sb(MSSP, &payload).await?;
                }
            }
            MXP => self.agreed.mxp = yes,
            CHARSET => self.agreed.charset = yes,
            _ => {}
        }
        Ok(())
    }

    async fn subnegotiation(&mut self, data: &[u8]) -> std::io::Result<()> {
        let Some((&option, payload)) = data.split_first() else {
            return Ok(());
        };
        let text = String::from_utf8_lossy(payload.get(1..).unwrap_or_default());
        match option {
            TTYPE => println!("  client terminal type: {text}"),
            NAWS if payload.len() >= 4 => println!(
                "  client window size: {}x{}",
                u16::from_be_bytes([payload[0], payload[1]]),
                u16::from_be_bytes([payload[2], payload[3]])
            ),
            GMCP => println!("  client GMCP: {}", String::from_utf8_lossy(payload)),
            CHARSET => println!("  client CHARSET reply: {text}"),
            MSDP => {
                let printable: String = payload
                    .iter()
                    .map(|&b| if b < 7 { ' ' } else { char::from(b) })
                    .collect();
                println!("  client MSDP:{printable}");
                if printable.contains("LIST REPORTABLE_VARIABLES") {
                    let mut reply = vec![1];
                    reply.extend(b"REPORTABLE_VARIABLES");
                    reply.extend([2, 5]);
                    for var in ["HEALTH", "HEALTH_MAX", "ROOM_NAME"] {
                        reply.push(2);
                        reply.extend(var.as_bytes());
                    }
                    reply.push(6);
                    self.sb(MSDP, &reply).await?;
                } else if printable.contains("REPORT") {
                    self.vitals().await?;
                    self.sb(MSDP, &msdp_var("ROOM_NAME", "Town Square")).await?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    async fn look(&mut self) -> std::io::Result<()> {
        let room = room(self.room);
        let exits: Vec<String> = room
            .exits
            .iter()
            .map(|(direction, target)| format!("\"{direction}\":{target}"))
            .collect();
        // Haven-style Room.Info: full direction names, terrain as
        // `environment`.
        self.gmcp(
            "Room.Info",
            &format!(
                r#"{{"num":{},"name":"{}","area":"Demo","environment":"{}","exits":{{{}}}}}"#,
                room.num,
                room.name,
                room.environment,
                exits.join(",")
            ),
        )
        .await?;
        let names: Vec<&str> = room.exits.iter().map(|(direction, _)| *direction).collect();
        if room.num == 1 && self.agreed.mxp {
            // Line 1 is secure: links work there.
            self.text(concat!(
                "\x1b[1z<RName>Town Square</RName>\n",
                "\x1b[1zA fountain bubbles. A <send href=\"get &text;|look &text;\" hint=\"Get it|Look at it\">rusty sword</send> lies here.\n",
                "\x1b[1zExits: <send>north</send> <send>east</send> <send>down</send>  (click; right-click the sword)\n",
            ))
            .await
        } else if self.agreed.mxp {
            let links: Vec<String> = names.iter().map(|n| format!("<send>{n}</send>")).collect();
            self.text(&format!(
                "\x1b[1z<RName>{}</RName>\n{}\n\x1b[1zExits: {}\n",
                room.name,
                room.description,
                links.join(" ")
            ))
            .await
        } else {
            self.text(&format!(
                "\x1b[1;33m{}\x1b[0m\n{}\nExits: {}\n",
                room.name,
                room.description,
                names.join(" ")
            ))
            .await
        }
    }

    /// Moves through an exit, if there is one that way.
    async fn walk(&mut self, direction: &str) -> std::io::Result<()> {
        match room(self.room)
            .exits
            .iter()
            .find(|(name, _)| *name == direction)
        {
            Some((_, target)) => {
                self.room = *target;
                self.look().await
            }
            None => self.text("You can't go that way.\n").await,
        }
    }
}

/// One room of the demo world.
struct DemoRoom {
    num: u32,
    name: &'static str,
    environment: &'static str,
    description: &'static str,
    exits: &'static [(&'static str, u32)],
}

/// A small walkable area for trying the mapper: two levels, a bent path
/// (the Old Oak's south exit lands in the Market, not the square south of
/// it) and terrain of several kinds.
const WORLD: &[DemoRoom] = &[
    DemoRoom {
        num: 1,
        name: "Town Square",
        environment: "city",
        description: "A fountain bubbles. A rusty sword lies here.",
        exits: &[("north", 2), ("east", 3), ("down", 7)],
    },
    DemoRoom {
        num: 2,
        name: "North Road",
        environment: "city",
        description: "A cobbled road runs north out of town.",
        exits: &[("north", 4), ("south", 1)],
    },
    DemoRoom {
        num: 3,
        name: "Market",
        environment: "city",
        description: "Empty stalls line the street.",
        exits: &[("east", 5), ("west", 1)],
    },
    DemoRoom {
        num: 4,
        name: "Forest Edge",
        environment: "forest",
        description: "Tall pines start here.",
        exits: &[("east", 6), ("south", 2)],
    },
    DemoRoom {
        num: 5,
        name: "Docks",
        environment: "shallowwater",
        description: "Waves slap against the pier.",
        exits: &[("west", 3)],
    },
    DemoRoom {
        num: 6,
        name: "Old Oak",
        environment: "forest",
        description: "A huge oak. A winding path leads south to the market.",
        exits: &[("south", 3), ("up", 8), ("west", 4)],
    },
    DemoRoom {
        num: 7,
        name: "Cellar",
        environment: "indoors",
        description: "Damp stone walls.",
        exits: &[("up", 1)],
    },
    DemoRoom {
        num: 8,
        name: "Treetop",
        environment: "air",
        description: "You can see the whole town from here.",
        exits: &[("down", 6)],
    },
];

fn room(num: u32) -> &'static DemoRoom {
    WORLD
        .iter()
        .find(|room| room.num == num)
        .unwrap_or(&WORLD[0])
}

/// Full direction name for a movement command, if it is one.
fn direction(command: &str) -> Option<&'static str> {
    Some(match command {
        "n" | "north" => "north",
        "s" | "south" => "south",
        "e" | "east" => "east",
        "w" | "west" => "west",
        "u" | "up" => "up",
        "d" | "down" => "down",
        _ => return None,
    })
}

fn option_name(option: u8) -> String {
    match option {
        ECHO => "ECHO".into(),
        TTYPE => "TTYPE".into(),
        NAWS => "NAWS".into(),
        CHARSET => "CHARSET".into(),
        MSDP => "MSDP".into(),
        MSSP => "MSSP".into(),
        MCCP2 => "MCCP2".into(),
        MXP => "MXP".into(),
        GMCP => "GMCP".into(),
        25 => "EOR".into(),
        3 => "SGA".into(),
        other => other.to_string(),
    }
}

fn msdp_var(name: &str, value: &str) -> Vec<u8> {
    let mut out = vec![1];
    out.extend(name.as_bytes());
    out.push(2);
    out.extend(value.as_bytes());
    out
}

fn mssp_var(name: &str, value: &str) -> Vec<u8> {
    msdp_var(name, value)
}

async fn session(socket: Box<dyn Stream>) -> std::io::Result<()> {
    let mut conn = Conn {
        socket,
        input: Vec::new(),
        raw: Vec::new(),
        agreed: Agreed::default(),
        compressor: None,
        hp: 100,
        room: 1,
    };
    conn.send(&[
        IAC, DO, TTYPE, IAC, DO, NAWS, IAC, DO, CHARSET, IAC, WILL, MCCP2, IAC, WILL, GMCP, IAC,
        WILL, MSDP, IAC, WILL, MSSP, IAC, WILL, MXP,
    ])
    .await?;
    conn.send(&[IAC, SB, TTYPE, 1, IAC, SE]).await?;
    // Give the client a moment to answer the negotiation.
    let deadline = tokio::time::Instant::now() + Duration::from_millis(400);
    while let Ok(result) = tokio::time::timeout_at(deadline, conn.read_some()).await {
        if !result? {
            return Ok(());
        }
    }
    if conn.agreed.charset {
        conn.sb(CHARSET, b"\x01;UTF-8;ISO-8859-1").await?;
    }
    if conn.agreed.mccp {
        conn.send(&[IAC, SB, MCCP2, IAC, SE]).await?;
        conn.compressor = Some(Box::new(CompressorOxide::new(
            create_comp_flags_from_zip_params(6, 15, 0),
        )));
        println!("  mccp: compression started");
    }

    conn.text(&test_card()).await?;
    conn.prompt("What is your name? ").await?;
    let Some(name) = conn.line().await? else {
        return Ok(());
    };
    let name = match name.trim() {
        "" => "Stranger".to_string(),
        name => name.to_string(),
    };

    conn.send(&[IAC, WILL, ECHO]).await?;
    conn.prompt("Password (input should be hidden): ").await?;
    if conn.line().await?.is_none() {
        return Ok(());
    }
    conn.send(&[IAC, WONT, ECHO]).await?;
    conn.text(&format!("\n\nWelcome, \x1b[1;36m{name}\x1b[0m!\n\n"))
        .await?;
    if conn.agreed.mxp {
        conn.text("\x1b[6z<!ELEMENT RName '<COLOR #FFD700><B>' FLAG=RoomName>\x1b[5z")
            .await?;
    }
    conn.look().await?;

    loop {
        conn.vitals().await?;
        let hp = conn.hp;
        conn.prompt(&format!(
            "\x1b[32m<\x1b[1m{hp}\x1b[22mhp \x1b[1;34m42\x1b[22mmp\x1b[32m>\x1b[0m "
        ))
        .await?;
        let Some(command) = conn.line().await? else {
            return Ok(());
        };
        match command.trim() {
            "quit" => {
                conn.text("Goodbye!\n").await?;
                return Ok(());
            }
            "look" | "l" => conn.look().await?,
            walk if direction(walk).is_some() => {
                conn.walk(direction(walk).unwrap_or_default()).await?
            }
            "colors" => conn.text(&test_card()).await?,
            "mxp" if conn.agreed.mxp => {
                conn.text(concat!(
                    "\x1b[1zMXP: <b>bold</b> <i>italic</i> <u>underline</u> <s>strike</s> ",
                    "<color red>red</color> <color #40C0FF>#40C0FF</color> &lt;escaped&gt; &amp; ",
                    "<a href=\"https://github.com\">a web link</a> ",
                    "<send href=\"say hello\" prompt>edit-before-send</send>\n",
                ))
                .await?
            }
            "mxp" => conn.text("The client did not enable MXP.\n").await?,
            "latin1" => {
                conn.send(b"Latin-1 bytes: caf\xe9, na\xefve, \xa9 2026\r\n")
                    .await?
            }
            "hit" => {
                conn.hp = (conn.hp - 17).max(0);
                conn.text("\x1b[31mThe rat bites you!\x1b[0m\n").await?;
            }
            "heal" => {
                conn.hp = 100;
                conn.text("\x1b[32mYou feel better.\x1b[0m\n").await?;
            }
            "long" => {
                let line = "This line is deliberately long so you can see how the client wraps text that is wider than the window. ".repeat(4);
                conn.text(&format!("{line}\n")).await?
            }
            "spam" => {
                let text: String = (1..=2000)
                    .map(|n| format!("\x1b[3{}mLine {n} of 2000\x1b[0m\n", n % 7 + 1))
                    .collect();
                conn.text(&text).await?
            }
            "" => {}
            other => conn.text(&format!("You said: {other}\n")).await?,
        }
    }
}

fn test_card() -> String {
    let mut s = String::from("\n\x1b[1;33m=== Muddy test card ===\x1b[0m\n\n");
    s += "16 colors:  ";
    for i in 0..8 {
        s += &format!("\x1b[3{i}m#{i}\x1b[0m ");
    }
    s += "\nBold:       ";
    for i in 0..8 {
        s += &format!("\x1b[1;3{i}m#{i}\x1b[0m ");
    }
    s += "\nBright:     ";
    for i in 0..8 {
        s += &format!("\x1b[9{i}m#{i}\x1b[0m ");
    }
    s += "\nBackground: ";
    for i in 0..8 {
        s += &format!("\x1b[4{i}m  \x1b[0m");
    }
    s += "\n256 colors: ";
    for i in (16..232).step_by(6) {
        s += &format!("\x1b[48;5;{i}m \x1b[0m");
    }
    s += "\nTruecolor:  ";
    for i in 0..36 {
        let r = 255 - i * 7;
        let b = i * 7;
        s += &format!("\x1b[48;2;{r};80;{b}m \x1b[0m");
    }
    s += "\nStyles:     \x1b[1mbold\x1b[0m \x1b[2mdim\x1b[0m \x1b[3mitalic\x1b[0m \x1b[4munderline\x1b[0m \x1b[9mstrike\x1b[0m \x1b[7minverse\x1b[0m \x1b[8mhidden\x1b[0m(hidden)\n";
    s += "UTF-8:      héllo wörld — ⚔ ★ ♥ ☺\n";
    s += "Tabs:       a\tb\tc\n";
    s += "\nTry: look, mxp, latin1, hit, heal, colors, long, spam, quit\n\n";
    s
}
