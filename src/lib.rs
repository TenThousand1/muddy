//! MUDforge core: protocol, terminal and networking layers.
//!
//! Everything here is independent of the GUI so it can be tested on its own
//! (see `tests/`). The desktop application lives in `main.rs` and `ui/`.

pub mod network;
pub mod protocols;
pub mod telnet;
pub mod terminal;
