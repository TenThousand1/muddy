# Muddy — Project Handoff & Development Specification

> Original specification written during the initial ChatGPT planning session and
> imported on 2026-12-01. The only later change is the project name, which is
> now Muddy (see DECISIONS D21). For the verified state of the code, see
> [STATUS.md](STATUS.md); where they disagree, STATUS.md reflects what was
> actually built and tested.

**Project:** Muddy
**Language:** Rust
**Target platforms:** Windows and Linux
**Application type:** Desktop Telnet / MUD client
**Interface:** Hybrid terminal-style and modern graphical interface
**Current development stage:** Initial starter project created; local compilation and validation pending.

---

# 1. Project Vision

Build a completely custom Telnet/MUD client from scratch using Rust.

The objective is to create a modern, cross-platform desktop application that supports traditional text-based MUD gameplay while providing modern graphical features and extensibility.

This should not be a wrapper around an existing MUD client or terminal emulator.

We want ownership of the entire application stack:

- TCP networking.
- Telnet protocol implementation.
- Telnet option negotiation.
- Terminal and ANSI parsing.
- Text rendering.
- MUD-specific protocol extensions.
- Session management.
- Command processing.
- Configuration and persistence.
- Eventually, scripting and automation.

The application should be designed for long-term development, maintainability, performance, and extensibility.

# 2. Confirmed User Requirements

These decisions have already been made and should not be revisited without a good reason.

| Requirement | Decision |
|---|---|
| Programming language | Rust |
| Interface | Hybrid terminal and graphical |
| Operating systems | Windows and Linux |
| GUI framework | egui / eframe |
| Networking | Tokio |
| Telnet implementation | Custom, from scratch |
| Scripting | Deferred until later development |
| Project name | Muddy |

The interface should retain the feel of a traditional text-based MUD client without being restricted to a plain terminal.

Potential graphical features include:
- Multiple display panels.
- Configurable ANSI colors.
- Custom fonts and sizes.
- Searchable scrollback.
- Command input and history.
- Connection profiles.
- Connection status indicators.
- Optional character and server status panels.

# 3. Technology Stack

The initial recommended stack is:

| Technology | Responsibility |
|---|---|
| Rust | Core programming language |
| Tokio | Asynchronous networking |
| egui / eframe | Cross-platform desktop GUI |
| Serde | Serialization |
| TOML | Configuration storage |
| tracing | Logging and diagnostics |
| Regex | Future triggers and matching |
| tokio-util | Networking utilities |
| mlua | Potential future Lua scripting |

Scripting must remain outside the initial implementation scope.

Avoid unnecessary dependencies when implementing core protocol functionality. The objective is to understand and control the underlying protocol rather than outsource the important parts to an existing MUD client library.

# 4. Architecture

The application should have clearly separated layers.

## A. GUI Layer

Responsible for:
- Application window.
- Connection management interface.
- Game text display.
- Command input.
- Scrollback.
- Settings.
- Multiple display panels.

The GUI must not directly perform socket operations.

## B. Application Core

Responsible for:
- Session management.
- Application state.
- Event distribution.
- Configuration.
- Communication between GUI and networking.

Use asynchronous message channels to communicate with networking tasks.

## C. Telnet Protocol Engine

Responsible for:
- IAC command interpretation.
- Telnet option negotiation.
- Subnegotiation.
- Protocol state.
- Byte escaping.
- MUD-specific extensions.
- Compression support.

## D. Terminal Engine

Responsible for:
- ANSI escape sequences.
- Text attributes.
- Foreground and background colors.
- Cursor and display controls where required.
- Character encoding.
- Terminal output buffering.
- Scrollback data structures.

## E. Network Layer

Responsible for:
- TCP connections.
- Asynchronous reading and writing.
- Connection lifecycle.
- Reconnection handling.
- Timeouts.
- Network errors.

The network layer should be independent of the GUI.

# 5. Proposed Project Structure

```text
muddy/
│
├── Cargo.toml
├── Cargo.lock
├── README.md
│
├── src/
│   ├── main.rs
│   ├── app.rs
│
│   ├── network/
│   │   ├── mod.rs
│   │   ├── connection.rs
│   │   ├── session.rs
│   │   └── transport.rs
│
│   ├── telnet/
│   │   ├── mod.rs
│   │   ├── decoder.rs
│   │   ├── encoder.rs
│   │   ├── negotiation.rs
│   │   ├── commands.rs
│   │   └── subnegotiation.rs
│
│   ├── protocols/
│   │   ├── mod.rs
│   │   ├── gmcp.rs
│   │   ├── msdp.rs
│   │   ├── mccp.rs
│   │   └── mxp.rs
│
│   ├── terminal/
│   │   ├── mod.rs
│   │   ├── ansi.rs
│   │   ├── parser.rs
│   │   ├── buffer.rs
│   │   └── formatting.rs
│
│   ├── ui/
│   │   ├── mod.rs
│   │   ├── connection.rs
│   │   ├── game_window.rs
│   │   ├── command_input.rs
│   │   ├── settings.rs
│   │   └── panels.rs
│
│   ├── config/
│   │   ├── mod.rs
│   │   └── profiles.rs
│
│   └── scripting/
│       └── mod.rs
│
└── tests/
    ├── telnet_tests.rs
    ├── negotiation_tests.rs
    └── integration_tests.rs
```

This is the intended architecture, not necessarily the exact current filesystem. The existing starter project may have fewer modules.

# 6. Telnet Protocol Requirements

This is one of the most important parts of the project.

Telnet is not simply plain text transmitted over TCP. It uses protocol commands and option negotiation.

The implementation must support:

### Core Telnet commands

- IAC (Interpret As Command).
- WILL.
- WON'T.
- DO.
- DON'T.
- SB (Subnegotiation Begin).
- SE (Subnegotiation End).

### Important Telnet options

- ECHO.
- SUPPRESS-GO-AHEAD.
- TERMINAL-TYPE.
- NAWS (Negotiate About Window Size).
- BINARY.
- CHARSET.

### Protocol behavior

- Correct option negotiation.
- Escaped IAC bytes.
- Subnegotiation parsing.
- Incremental parsing.
- Stateful handling across TCP reads.
- Proper handling of incomplete commands.
- Correct outgoing Telnet encoding.

**Critical engineering requirement:**

TCP does not preserve application message boundaries.

A Telnet command may be split across multiple TCP reads, or multiple commands may arrive in one read.

Therefore, the Telnet decoder must be incremental and stateful. It must retain parser state between reads.

Do not assume one TCP read corresponds to one Telnet command or one complete line of text.

# 7. MUD-Specific Protocol Support

After core Telnet functionality is reliable, implement:

### MCCP
MUD Client Compression Protocol.

Support compressed server output, including correct transition into and handling of compressed streams.

### GMCP
Generic MUD Communication Protocol.

Support structured server-to-client messages and eventual client-to-server communication.

### MSDP
MUD Server Data Protocol.

Support structured MUD data, including character statistics and status information.

### MXP
MUD eXtension Protocol.

Support enhanced text, formatting, and interactive content where appropriate.

These extensions should be independent modules built on top of the Telnet engine.

# 8. Terminal Rendering

The terminal engine should support:

- ANSI escape sequences.
- Standard 16-color ANSI palette.
- 256-color support.
- Truecolor (24-bit RGB).
- Bold.
- Italic.
- Underline.
- Strikethrough where supported.
- Foreground and background colors.
- UTF-8.
- Configurable fonts.
- Text selection and copying.
- Searchable scrollback.

Be careful to distinguish between:
1. Telnet protocol parsing.
2. ANSI terminal parsing.
3. GUI rendering.

These should be separate processing stages.

Do not implement ANSI parsing directly inside the GUI rendering code.

# 9. User Interface Direction

The desired experience is a hybrid between a traditional MUD client and a modern desktop application.

A potential layout:

- Main game output window.
- Command input at the bottom.
- Optional character status panel.
- Optional secondary output windows.
- Connection/session controls.
- Scrollback and search.
- Configurable display settings.

The user should be able to maintain a traditional text-focused experience while optionally enabling graphical elements.

Avoid making the interface unnecessarily complicated.

# 10. Development Roadmap

Follow this order.

## Phase 1 — Foundation

- Validate the existing starter project.
- Establish clean project structure.
- Establish application state.
- Implement TCP networking.
- Implement connection lifecycle.
- Establish GUI/network communication channels.

## Phase 2 — Telnet Engine

- Build incremental Telnet parser.
- Implement IAC handling.
- Implement option negotiation.
- Implement subnegotiation.
- Implement outgoing Telnet encoding.
- Add terminal type negotiation.
- Add NAWS.
- Add protocol tests.

## Phase 3 — Terminal Engine

- Implement ANSI parser.
- Implement color handling.
- Implement text formatting.
- Implement UTF-8 handling.
- Implement scrollback.
- Integrate terminal output with GUI.

## Phase 4 — MUD Compatibility

- GMCP.
- MSDP.
- MCCP.
- MXP.
- Compatibility testing against real MUD servers.

## Phase 5 — Advanced Client Features

- Multiple sessions.
- Connection profiles.
- Command history.
- Searchable logs.
- Aliases.
- Triggers.
- Additional display panels.

## Phase 6 — Scripting

Only after the core client is reliable:

- Lua scripting.
- Trigger automation.
- Script event hooks.
- User-defined commands.
- Script configuration and debugging.

## Phase 7 — Release Engineering

- Windows builds.
- Linux builds.
- Installers/packages.
- Configuration persistence.
- Logging and diagnostics.
- Release testing.

# 11. Testing Requirements

Protocol correctness is a priority.

Create unit tests for:

- Every Telnet command.
- Every negotiation state.
- Escaped IAC bytes.
- Split commands across TCP reads.
- Multiple commands in one read.
- Incomplete subnegotiations.
- Invalid protocol sequences.
- ANSI escape sequences.
- UTF-8 sequences split across reads.
- Compression transitions.
- Disconnects during protocol negotiation.

Eventually, create a local mock Telnet/MUD server for deterministic integration testing.

Do not depend exclusively on public MUD servers for testing.

# 12. Current Project Status

A starter project archive was created in the original conversation.

It reportedly contains:

- Cargo project configuration.
- Application entry point.
- Initial egui interface.
- Tokio asynchronous networking.
- Basic TCP connection handling.
- Initial Telnet IAC decoder.
- Basic option negotiation rejection.
- Command input and output.
- Bounded scrollback.
- Initial protocol unit tests.
- README.

**Important:** The original starter project has not yet been compiled or executed locally. Its implementation status is based on the previous development handoff, not verified build results.

*(Superseded: compiled and tested locally on 2026-12-01 — see [STATUS.md](STATUS.md).)*

# 13. Immediate Next Actions for the AI Coding Agent

Do not immediately start adding advanced features.

First:

1. Inspect the complete existing source tree.
2. Read Cargo.toml and README.md.
3. Review every existing Rust module.
4. Identify incomplete implementations and architectural problems.
5. Run `cargo fmt --check`.
6. Run `cargo check`.
7. Run `cargo test`.
8. Fix compilation and test failures.
9. Report the actual project state.

After validating the existing code, prioritize the incremental Telnet parser.

The parser should be designed as a proper state machine, with explicit states for:

- Data.
- IAC.
- Negotiation command.
- Negotiation option.
- Subnegotiation.
- Subnegotiation IAC.

It should consume arbitrary byte chunks and emit decoded data and protocol events without assuming TCP read boundaries.

Add comprehensive tests for fragmented and combined input.

Do not prematurely implement scripting, complex GUI functionality, or every MUD extension before the core protocol engine is reliable.

# 14. Development Principles

The following principles should guide all future development:

1. Implement core functionality ourselves rather than wrapping existing MUD clients.
2. Keep networking independent of the GUI.
3. Keep Telnet parsing independent of ANSI parsing.
4. Use asynchronous networking without blocking the GUI.
5. Write tests alongside protocol implementations.
6. Prefer modular, understandable Rust code.
7. Avoid unnecessary dependencies.
8. Preserve Windows and Linux compatibility.
9. Keep the interface configurable.
10. Do not sacrifice protocol correctness for implementation speed.

**Overall objective:** Build a polished, reliable, extensible Rust-native MUD client with complete control over its networking, protocol handling, terminal rendering, and desktop experience.
