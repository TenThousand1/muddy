//! Telnet protocol engine (RFC 854 and friends).
//!
//! Layers, from bytes up:
//!
//! 1. [`decoder`] — incremental byte-stream parser emitting [`TelnetEvent`]s.
//! 2. [`negotiation`] — RFC 1143 option state machine ([`Negotiator`]).
//! 3. [`session`] — ties the two together and implements the supported
//!    options ([`TelnetSession`]).
//!
//! [`encoder`] builds outgoing bytes. Nothing in this module performs I/O or
//! depends on Tokio or the GUI.

pub mod commands;
pub mod decoder;
pub mod encoder;
pub mod negotiation;
pub mod session;

pub use decoder::{TelnetDecoder, TelnetEvent, Verb};
pub use negotiation::{Negotiator, OptionChange, OptionPolicy, QState, Side};
pub use session::{
    CLIENT_NAME, CLIENT_VERSION, Protocols, SessionEvent, TelnetConfig, TelnetSession,
};
