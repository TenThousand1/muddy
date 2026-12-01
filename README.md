# MUDforge

A cross-platform Rust Telnet/MUD client, starting with Windows and Linux.

## Current prototype

- eframe/egui desktop shell
- Tokio TCP connection running independently of the UI
- Incremental Telnet IAC filtering and conservative option refusal
- Basic command sending and bounded text scrollback
- Unit tests for the initial Telnet decoder

## Documentation

- [docs/HANDOFF.md](docs/HANDOFF.md) — project vision, requirements, architecture and roadmap
- [docs/STATUS.md](docs/STATUS.md) — verified baseline status, known defects and next tasks

## Build

Install a current stable Rust toolchain, then run:

```sh
cargo run
```

Run tests:

```sh
cargo test
```

On Linux, eframe may require system development packages for your selected windowing/graphics backend. See the eframe documentation for platform prerequisites.

## Current limitations

This is an initial foundation, not yet a full Telnet or MUD implementation. ANSI escape sequences are currently displayed as ordinary text; option negotiation is intentionally conservative; compression, GMCP, MSDP, MXP, encoding selection, profile persistence, and scripting are not implemented yet.

The Disconnect button currently drops the UI's connection handle; a future session manager will add an explicit cancellation channel and robust reconnect lifecycle.
