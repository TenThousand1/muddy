//! Telnet command bytes (RFC 854) and option codes used by MUDs.

// --- Commands -------------------------------------------------------------

/// End of record marker, used by MUDs to mark prompts (RFC 885).
pub const EOR: u8 = 239;
/// Subnegotiation end.
pub const SE: u8 = 240;
/// No operation.
pub const NOP: u8 = 241;
/// Data mark.
pub const DM: u8 = 242;
/// Break.
pub const BRK: u8 = 243;
/// Interrupt process.
pub const IP: u8 = 244;
/// Abort output.
pub const AO: u8 = 245;
/// Are you there.
pub const AYT: u8 = 246;
/// Erase character.
pub const EC: u8 = 247;
/// Erase line.
pub const EL: u8 = 248;
/// Go ahead. MUDs send it after a prompt.
pub const GA: u8 = 249;
/// Subnegotiation begin.
pub const SB: u8 = 250;
pub const WILL: u8 = 251;
pub const WONT: u8 = 252;
pub const DO: u8 = 253;
pub const DONT: u8 = 254;
/// Interpret as command.
pub const IAC: u8 = 255;

// --- Options --------------------------------------------------------------

pub mod option {
    /// RFC 856.
    pub const BINARY: u8 = 0;
    /// RFC 857.
    pub const ECHO: u8 = 1;
    /// Suppress go-ahead, RFC 858.
    pub const SGA: u8 = 3;
    /// Terminal type, RFC 1091 (plus the MUD Terminal Type Standard).
    pub const TTYPE: u8 = 24;
    /// End of record, RFC 885.
    pub const EOR: u8 = 25;
    /// Negotiate about window size, RFC 1073.
    pub const NAWS: u8 = 31;
    /// RFC 2066.
    pub const CHARSET: u8 = 42;
    /// MUD Server Data Protocol.
    pub const MSDP: u8 = 69;
    /// MUD Server Status Protocol.
    pub const MSSP: u8 = 70;
    /// MUD Client Compression Protocol v2.
    pub const MCCP2: u8 = 86;
    /// MUD eXtension Protocol.
    pub const MXP: u8 = 91;
    /// Generic MUD Communication Protocol.
    pub const GMCP: u8 = 201;
}

/// TERMINAL-TYPE subnegotiation codes (RFC 1091).
pub mod ttype {
    pub const IS: u8 = 0;
    pub const SEND: u8 = 1;
}

/// Human-readable option name for logs and diagnostics.
pub fn option_name(option: u8) -> String {
    let name = match option {
        option::BINARY => "BINARY",
        option::ECHO => "ECHO",
        option::SGA => "SGA",
        option::TTYPE => "TTYPE",
        option::EOR => "EOR",
        option::NAWS => "NAWS",
        option::CHARSET => "CHARSET",
        option::MSDP => "MSDP",
        option::MSSP => "MSSP",
        option::MCCP2 => "MCCP2",
        option::MXP => "MXP",
        option::GMCP => "GMCP",
        other => return format!("OPTION-{other}"),
    };
    name.to_string()
}
