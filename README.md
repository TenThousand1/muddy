# MUDforge

A cross-platform Rust Telnet/MUD client, starting with Windows and Linux.

## Current state

- eframe/egui desktop shell; Tokio networking on its own thread
- Connection lifecycle: connecting / connected / disconnected, cancel, timeout
- Telnet engine written from scratch (`src/telnet/`):
  - incremental decoder that is independent of TCP read boundaries
  - RFC 1143 option negotiation (no negotiation loops)
  - ECHO (password masking), SGA, EOR/GA prompt markers,
    TERMINAL-TYPE (MTTS cycling) and NAWS (window size follows the output area)
- Command input with Enter-to-send, bounded scrollback
- Unit tests, chunking/fragmentation tests and mock-server integration tests

See [docs/STATUS.md](docs/STATUS.md) for what is not done yet.

## Layout

```text
src/
├── lib.rs          library crate: everything testable without the GUI
├── main.rs         desktop app entry point
├── telnet/         protocol engine (no I/O): decoder, encoder, negotiation, session
├── network/        Tokio connection task, talks to the app through channels
└── ui/             egui application
tests/
├── telnet_tests.rs       fragmentation tests (every split point, every chunk size)
└── integration_tests.rs  real TCP against a local mock server
```

## Documentation

- [docs/HANDOFF.md](docs/HANDOFF.md) — project vision, requirements, architecture and roadmap
- [docs/STATUS.md](docs/STATUS.md) — current status, known defects and next tasks
- [docs/DECISIONS.md](docs/DECISIONS.md) — architectural decision log

## Build

Requires Rust 1.88 or newer.

```sh
cargo run
cargo test
```

Set `RUST_LOG=debug` to see Telnet negotiation in the log.

On Linux, eframe needs the X11/Wayland development packages. On Debian/Ubuntu:

```sh
sudo apt-get install libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev \
  libxkbcommon-dev libwayland-dev libgl1-mesa-dev
```

CI (GitHub Actions) runs rustfmt, clippy and the tests on Windows and Linux.

## Current limitations

ANSI escape sequences are displayed as raw text, server text is split into
lines per network read, and MCCP, GMCP, MSDP, MXP, CHARSET, profiles and
scripting are not implemented yet.
