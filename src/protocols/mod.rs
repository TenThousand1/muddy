//! MUD protocol extensions built on the Telnet engine.
//!
//! Each module parses and builds payloads only; the
//! [`TelnetSession`](crate::telnet::TelnetSession) decides when to use them.
//! MXP is text-level, so the [`Terminal`](crate::terminal::Terminal) drives it.

pub mod charset;
pub mod gmcp;
pub mod mccp;
pub mod msdp;
pub mod mxp;
