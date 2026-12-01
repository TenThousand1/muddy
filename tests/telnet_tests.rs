//! Fragmentation tests: the decoder and session must produce the same result
//! no matter how the byte stream is split into TCP reads.

use mudforge::telnet::commands::{DO, EOR, GA, IAC, NOP, SB, SE, WILL, WONT, option, ttype};
use mudforge::telnet::{SessionEvent, TelnetDecoder, TelnetEvent, TelnetSession};

/// A server stream exercising every construct the decoder understands.
fn sample_stream() -> Vec<u8> {
    let mut s = Vec::new();
    s.extend(b"Welcome!\r\n");
    s.extend([IAC, WILL, option::ECHO]);
    s.extend([IAC, DO, option::TTYPE]);
    s.extend([IAC, DO, option::NAWS]);
    s.extend([IAC, WILL, option::EOR]);
    s.extend([IAC, WILL, option::MCCP2]);
    s.extend([IAC, SB, option::TTYPE, ttype::SEND, IAC, SE]);
    s.extend(b"Name: ");
    s.extend([IAC, GA]);
    s.extend(b"bytes \xff\xff escaped\r\0 cr-nul\r\n");
    s.extend([IAC, SB, option::GMCP]);
    s.extend(b"Char.Vitals {\"hp\":10}");
    s.extend([IAC, IAC, IAC, SE]);
    s.extend([IAC, NOP]);
    s.extend("UTF-8: héllo ⚔\r\n".as_bytes());
    s.extend([IAC, SB, option::TTYPE, ttype::SEND, IAC, SE]);
    s.extend([IAC, WONT, option::ECHO]);
    s.extend(b"HP> ");
    s.extend([IAC, EOR]);
    s
}

/// Merges adjacent `Data` events so different chunkings compare equal.
fn normalize(events: Vec<TelnetEvent>) -> Vec<TelnetEvent> {
    let mut out: Vec<TelnetEvent> = Vec::new();
    for event in events {
        match (out.last_mut(), event) {
            (Some(TelnetEvent::Data(previous)), TelnetEvent::Data(data)) => previous.extend(data),
            (_, event) => out.push(event),
        }
    }
    out
}

fn normalize_session(events: Vec<SessionEvent>) -> Vec<SessionEvent> {
    let mut out: Vec<SessionEvent> = Vec::new();
    for event in events {
        match (out.last_mut(), event) {
            (Some(SessionEvent::Data(previous)), SessionEvent::Data(data)) => previous.extend(data),
            (_, event) => out.push(event),
        }
    }
    out
}

fn decode_chunks<'a>(chunks: impl IntoIterator<Item = &'a [u8]>) -> Vec<TelnetEvent> {
    let mut decoder = TelnetDecoder::new();
    let events = chunks
        .into_iter()
        .flat_map(|chunk| decoder.decode(chunk))
        .collect();
    assert!(decoder.is_idle(), "decoder left mid-sequence");
    normalize(events)
}

fn session_chunks<'a>(chunks: impl IntoIterator<Item = &'a [u8]>) -> (Vec<SessionEvent>, Vec<u8>) {
    let mut session = TelnetSession::default();
    let mut events = Vec::new();
    let mut output = Vec::new();
    for chunk in chunks {
        events.extend(session.receive(chunk));
        output.extend(session.take_output());
    }
    (normalize_session(events), output)
}

#[test]
fn whole_stream_decodes_as_expected() {
    let events = decode_chunks([sample_stream().as_slice()]);
    assert_eq!(
        events.first(),
        Some(&TelnetEvent::Data(b"Welcome!\r\n".to_vec()))
    );
    assert!(events.contains(&TelnetEvent::Command(GA)));
    assert!(events.contains(&TelnetEvent::Command(EOR)));
    assert!(events.contains(&TelnetEvent::Subnegotiation {
        option: option::GMCP,
        data: [b"Char.Vitals {\"hp\":10}".as_slice(), &[IAC]].concat(),
    }));
    assert!(events.contains(&TelnetEvent::Data(
        b"bytes \xff escaped\r cr-nul\r\n".to_vec()
    )));
}

#[test]
fn byte_at_a_time_matches_whole_stream() {
    let stream = sample_stream();
    let expected = decode_chunks([stream.as_slice()]);
    assert_eq!(decode_chunks(stream.chunks(1)), expected);
}

#[test]
fn every_two_way_split_matches_whole_stream() {
    let stream = sample_stream();
    let expected = decode_chunks([stream.as_slice()]);
    for split in 0..=stream.len() {
        let (a, b) = stream.split_at(split);
        assert_eq!(decode_chunks([a, b]), expected, "split at byte {split}");
    }
}

#[test]
fn every_chunk_size_matches_whole_stream() {
    let stream = sample_stream();
    let expected = decode_chunks([stream.as_slice()]);
    for size in 1..=stream.len() {
        assert_eq!(
            decode_chunks(stream.chunks(size)),
            expected,
            "chunk size {size}"
        );
    }
}

#[test]
fn session_replies_are_independent_of_chunking() {
    let stream = sample_stream();
    let expected = session_chunks([stream.as_slice()]);
    for split in 0..=stream.len() {
        let (a, b) = stream.split_at(split);
        assert_eq!(session_chunks([a, b]), expected, "split at byte {split}");
    }
    assert_eq!(session_chunks(stream.chunks(1)), expected);
}

#[test]
fn session_handles_full_login_sequence() {
    let (events, output) = session_chunks([sample_stream().as_slice()]);

    let mut expected_output = Vec::new();
    expected_output.extend([IAC, DO, option::ECHO]);
    expected_output.extend([IAC, WILL, option::TTYPE]);
    expected_output.extend([IAC, WILL, option::NAWS]);
    expected_output.extend([IAC, SB, option::NAWS, 0, 80, 0, 24, IAC, SE]);
    expected_output.extend([IAC, DO, option::EOR]);
    expected_output.extend([IAC, mudforge::telnet::commands::DONT, option::MCCP2]);
    expected_output.extend([IAC, SB, option::TTYPE, ttype::IS]);
    expected_output.extend(b"MUDFORGE");
    expected_output.extend([IAC, SE]);
    expected_output.extend([IAC, SB, option::TTYPE, ttype::IS]);
    expected_output.extend(b"ANSI");
    expected_output.extend([IAC, SE]);
    expected_output.extend([IAC, mudforge::telnet::commands::DONT, option::ECHO]);
    assert_eq!(output, expected_output);

    let echo: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            SessionEvent::RemoteEcho(on) => Some(*on),
            _ => None,
        })
        .collect();
    assert_eq!(echo, vec![true, false]);
    assert_eq!(
        events
            .iter()
            .filter(|e| **e == SessionEvent::Prompt)
            .count(),
        2
    );
}
