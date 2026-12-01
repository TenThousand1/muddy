//! Terminal engine fragmentation tests and an end-to-end pipeline test:
//! the rendered lines must not depend on how the bytes were split.

use mudforge::telnet::{SessionEvent, TelnetSession};
use mudforge::terminal::{Color, Line, LineKind, Terminal};

/// Realistic MUD output: colors (16/256/truecolor), UTF-8, blank lines,
/// tabs, an OSC title and a prompt without a newline.
fn sample() -> Vec<u8> {
    let mut s = Vec::new();
    s.extend(b"\x1b]0;The Forge\x07");
    s.extend(b"\x1b[1;33mThe Town Square\x1b[0m\r\n");
    s.extend(b"\r\n");
    s.extend("A fountain bubbles here. Ünïcödé ⚔ 🐉\r\n".as_bytes());
    s.extend(b"\x1b[38;5;208mOrange\x1b[39m and \x1b[38;2;10;200;30mtruecolor\x1b[m\r\n");
    s.extend(b"Exits:\tnorth south\n\r");
    s.extend(b"\x1b[32m<100hp 50mv>\x1b[0m ");
    s
}

#[derive(Debug, PartialEq)]
struct Snapshot {
    lines: Vec<(String, LineKind, Vec<Color>)>,
    current: String,
}

fn snapshot(terminal: &Terminal) -> Snapshot {
    let describe = |line: &Line| {
        (
            line.text(),
            line.kind,
            line.spans.iter().map(|span| span.style.fg).collect(),
        )
    };
    Snapshot {
        lines: terminal.lines().iter().map(describe).collect(),
        current: terminal.current_line().text(),
    }
}

fn feed_chunks<'a>(chunks: impl IntoIterator<Item = &'a [u8]>) -> Snapshot {
    let mut terminal = Terminal::default();
    for chunk in chunks {
        terminal.feed(chunk);
    }
    snapshot(&terminal)
}

#[test]
fn renders_expected_lines() {
    let snap = feed_chunks([sample().as_slice()]);
    let texts: Vec<&str> = snap.lines.iter().map(|(t, _, _)| t.as_str()).collect();
    assert_eq!(
        texts,
        [
            "The Town Square",
            "",
            "A fountain bubbles here. Ünïcödé ⚔ 🐉",
            "Orange and truecolor",
            "Exits:  north south",
        ]
    );
    assert_eq!(snap.current, "<100hp 50mv> ");
    assert_eq!(snap.lines[0].2, [Color::Indexed(3)]);
    assert_eq!(
        snap.lines[3].2,
        [Color::Indexed(208), Color::Default, Color::Rgb(10, 200, 30)]
    );
}

#[test]
fn every_split_point_gives_the_same_result() {
    let stream = sample();
    let expected = feed_chunks([stream.as_slice()]);
    for split in 0..=stream.len() {
        let (a, b) = stream.split_at(split);
        assert_eq!(feed_chunks([a, b]), expected, "split at byte {split}");
    }
}

#[test]
fn every_chunk_size_gives_the_same_result() {
    let stream = sample();
    let expected = feed_chunks([stream.as_slice()]);
    for size in 1..=stream.len() {
        assert_eq!(
            feed_chunks(stream.chunks(size)),
            expected,
            "chunk size {size}"
        );
    }
}

/// Telnet session → terminal, the same path the app uses, with the stream
/// cut into small pieces that split Telnet commands, escapes and UTF-8.
#[test]
fn telnet_and_terminal_pipeline() {
    let mut stream = Vec::new();
    stream.extend("\x1b[31mHélló\x1b[0m\r\n".as_bytes());
    stream.extend(b"Password: \xff\xf9"); // IAC GA
    stream.extend(b"\xff\xfb\x01"); // IAC WILL ECHO

    for size in 1..=stream.len() {
        let mut session = TelnetSession::default();
        let mut terminal = Terminal::default();
        for chunk in stream.chunks(size) {
            for event in session.receive(chunk) {
                match event {
                    SessionEvent::Data(bytes) => terminal.feed(&bytes),
                    SessionEvent::Prompt => terminal.prompt(),
                    _ => {}
                }
            }
        }
        let texts: Vec<String> = terminal.lines().iter().map(Line::text).collect();
        assert_eq!(texts, ["Hélló", "Password: "], "chunk size {size}");
        assert_eq!(terminal.lines()[1].kind, LineKind::Prompt);
        assert!(session.remote_echo());
    }
}
