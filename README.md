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
- Terminal engine written from scratch (`src/terminal/`):
  - incremental UTF-8 and ANSI parsing, independent of read boundaries
  - 16 / 256 / truecolor, bold-as-bright, dim, italic, underline,
    strikethrough, inverse, hidden
  - line assembly, prompts (GA/EOR) with your command echoed after them
- Styled output with terminal-style wrapping, 10 000-line scrollback,
  selectable text; View menu for font size and color palette
- Command input with Enter-to-send; typing always goes to the command line
- Unit, fragmentation, pipeline and mock-server integration tests

See [docs/STATUS.md](docs/STATUS.md) for what is not done yet.

## Layout

```text
src/
├── lib.rs          library crate: everything testable without the GUI
├── main.rs         desktop app entry point
├── telnet/         protocol engine (no I/O): decoder, encoder, negotiation, session
├── terminal/       UTF-8, ANSI parser, styles, palette, scrollback (no GUI)
├── network/        Tokio connection task, talks to the app through channels
└── ui/             egui application (terminal_view.rs renders the terminal)
tests/
├── telnet_tests.rs       Telnet fragmentation (every split point, every chunk size)
├── terminal_tests.rs     terminal fragmentation and Telnet-to-terminal pipeline
└── integration_tests.rs  real TCP against a local mock server
examples/
└── demo_server.rs        local test MUD for trying the client
```

## Documentation

- [docs/HANDOFF.md](docs/HANDOFF.md) — project vision, requirements, architecture and roadmap
- [docs/STATUS.md](docs/STATUS.md) — current status, known defects and next tasks
- [docs/DECISIONS.md](docs/DECISIONS.md) — architectural decision log

## Build

Requires Rust 1.88 or newer.

```sh
cargo run --release                    # start the client
cargo run --release -- aardmud.org 23  # start and connect (port defaults to 23)
cargo test
```

Set `RUST_LOG=debug` to see Telnet negotiation in the log.

### Try it without a real MUD

```sh
cargo run --example demo_server        # terminal 1: test MUD on 127.0.0.1:4000
cargo run --release -- localhost 4000  # terminal 2
```

It shows a color/UTF-8 test card, a prompt, a masked password, and the
commands `colors`, `long`, `spam` and `quit`.

On Linux, eframe needs the X11/Wayland development packages. On Debian/Ubuntu:

```sh
sudo apt-get install libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev \
  libxkbcommon-dev libwayland-dev libgl1-mesa-dev
```

CI (GitHub Actions) runs rustfmt, clippy and the tests on Windows and Linux,
and runs the release build on Linux under Xvfb connected to the demo server.

## Current limitations

Bold text is shown as a brighter color (no bold font weight yet); cursor
movement sequences are ignored; only UTF-8 servers are supported. MCCP, GMCP,
MSDP, MXP, CHARSET, search, logging, profiles and scripting are not
implemented yet.
