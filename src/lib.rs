//! Muddy core: protocol, terminal, networking, automation and settings.
//!
//! Everything here is independent of the GUI so it can be tested on its own
//! (see `tests/`). The desktop application lives in `main.rs` and `ui/`.

pub mod automation;
pub mod config;
pub mod logging;
pub mod mapper;
pub mod network;
pub mod protocols;
pub mod telnet;
pub mod terminal;
