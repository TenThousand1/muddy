//! Headless compatibility probe: connects to a MUD with MUDforge's Telnet
//! session and terminal engine, answers protocol negotiation only (never logs
//! in or sends commands), and prints what was negotiated plus the first
//! screen of text.
//!
//! ```sh
//! cargo run --example probe -- aardmud.org 23
//! cargo run --example probe -- discworld.atuin.net 4242 10   # listen 10 s
//! ```

use std::collections::BTreeSet;
use std::time::Duration;

use mudforge::telnet::commands::option_name;
use mudforge::telnet::{SessionEvent, Side, TelnetConfig, TelnetSession};
use mudforge::terminal::{Line, Terminal};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let host = args.next().ok_or("usage: probe <host> [port] [seconds]")?;
    let port: u16 = args.next().map(|p| p.parse()).transpose()?.unwrap_or(23);
    let seconds: u64 = args.next().map(|s| s.parse()).transpose()?.unwrap_or(6);

    let address = format!("{host}:{port}");
    println!("== {address}");
    let mut socket =
        tokio::time::timeout(Duration::from_secs(10), TcpStream::connect(&address)).await??;
    let mut session = TelnetSession::new(TelnetConfig::default());
    let mut terminal = Terminal::default();

    let mut enabled = BTreeSet::new();
    let mut refused_by_us = BTreeSet::new();
    let mut gmcp_packages = BTreeSet::new();
    let mut msdp_vars = BTreeSet::new();
    let mut mssp = None;
    let mut notes = Vec::new();
    let (mut bytes_in, mut prompts) = (0usize, 0usize);

    let deadline = tokio::time::Instant::now() + Duration::from_secs(seconds);
    let mut buffer = vec![0; 16 * 1024];
    loop {
        let read = tokio::time::timeout_at(deadline, socket.read(&mut buffer)).await;
        let count = match read {
            Err(_) => break, // time is up
            Ok(Ok(0)) => {
                notes.push("server closed the connection".to_string());
                break;
            }
            Ok(Ok(count)) => count,
            Ok(Err(error)) => {
                notes.push(format!("read error: {error}"));
                break;
            }
        };
        bytes_in += count;
        for event in session.receive(&buffer[..count]) {
            match event {
                SessionEvent::Data(data) => terminal.feed(&data),
                SessionEvent::Prompt => {
                    prompts += 1;
                    terminal.prompt();
                }
                SessionEvent::OptionChanged(change) => {
                    let name = format!(
                        "{}({})",
                        option_name(change.option),
                        if change.side == Side::Local {
                            "us"
                        } else {
                            "server"
                        }
                    );
                    if change.enabled {
                        enabled.insert(name);
                    } else {
                        enabled.remove(&name);
                    }
                }
                SessionEvent::Mxp(on) => terminal.set_mxp(on),
                SessionEvent::Compression(on) => {
                    notes.push(format!("MCCP {}", if on { "started" } else { "ended" }))
                }
                SessionEvent::Charset(name) => notes.push(format!("CHARSET agreed: {name}")),
                SessionEvent::Gmcp(message) => {
                    gmcp_packages.insert(message.package);
                }
                SessionEvent::Msdp(vars) => msdp_vars.extend(vars.keys().cloned()),
                SessionEvent::Mssp(vars) => {
                    let get = |key: &str| {
                        vars.get(key)
                            .map(|v| v.to_string().trim_matches('"').to_string())
                            .unwrap_or_default()
                    };
                    mssp = Some(format!(
                        "NAME={} CODEBASE={} PLAYERS={}",
                        get("NAME"),
                        get("CODEBASE"),
                        get("PLAYERS")
                    ));
                }
                SessionEvent::Subnegotiation { option, data } => {
                    notes.push(format!(
                        "unhandled SB {} ({} bytes)",
                        option_name(option),
                        data.len()
                    ));
                }
                SessionEvent::Error(error) => {
                    notes.push(format!("PROTOCOL ERROR: {error}"));
                }
                SessionEvent::RemoteEcho(_) => {}
            }
        }
        // Record refusals: options the server asked for that we said no to.
        let output = session.take_output();
        for window in output.windows(3) {
            if window[0] == 255 && (window[1] == 254 || window[1] == 252) {
                refused_by_us.insert(option_name(window[2]));
            }
        }
        for reply in terminal.take_replies() {
            notes.push(format!(
                "MXP reply sent: {}",
                reply.trim_start_matches('\x1b')
            ));
            let mut line = reply.into_bytes();
            line.extend(b"\r\n");
            socket.write_all(&line).await?;
        }
        if !output.is_empty() {
            socket.write_all(&output).await?;
        }
    }

    let (compressed, plain) = session.compression_totals();
    println!("bytes received: {bytes_in}; prompts (GA/EOR): {prompts}");
    if compressed > 0 {
        println!(
            "MCCP: {compressed} compressed -> {plain} bytes ({:.1}x)",
            plain as f64 / compressed.max(1) as f64
        );
    }
    println!("enabled: {}", join(&enabled));
    println!("refused by us: {}", join(&refused_by_us));
    if !gmcp_packages.is_empty() {
        println!("GMCP packages: {}", join(&gmcp_packages));
    }
    if !msdp_vars.is_empty() {
        println!(
            "MSDP variables: {} ({} total)",
            join_first(&msdp_vars, 12),
            msdp_vars.len()
        );
    }
    if let Some(mssp) = mssp {
        println!("MSSP: {mssp}");
    }
    for note in notes {
        println!("note: {note}");
    }
    let lines: Vec<String> = terminal
        .lines()
        .iter()
        .map(Line::text)
        .filter(|line| !line.trim().is_empty())
        .collect();
    let links = terminal
        .lines()
        .iter()
        .flat_map(|line| &line.spans)
        .filter(|span| span.link.is_some())
        .count();
    let colored = terminal
        .lines()
        .iter()
        .flat_map(|line| &line.spans)
        .filter(|span| span.style != Default::default())
        .count();
    let replacement = lines.iter().filter(|l| l.contains('\u{FFFD}')).count();
    println!(
        "text: {} lines, {colored} styled spans, {links} MXP link spans, {replacement} lines with U+FFFD",
        lines.len()
    );
    println!("--- first lines ---");
    for line in lines.iter().take(15) {
        println!("| {line}");
    }
    Ok(())
}

fn join(set: &BTreeSet<String>) -> String {
    if set.is_empty() {
        "-".into()
    } else {
        set.iter().cloned().collect::<Vec<_>>().join(", ")
    }
}

fn join_first(set: &BTreeSet<String>, n: usize) -> String {
    set.iter().take(n).cloned().collect::<Vec<_>>().join(", ")
}
