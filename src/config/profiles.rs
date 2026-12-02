//! Connection profiles: a named server plus its own aliases, triggers and
//! screen layout.

use serde::{Deserialize, Serialize};

use super::GameLayout;
use crate::automation::{Alias, Trigger};
use crate::terminal::Encoding;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    pub name: String,
    pub host: String,
    pub port: u16,
    /// Overrides the default text encoding for this server.
    pub encoding: Option<Encoding>,
    /// Write a log file for every session with this profile.
    pub log_sessions: bool,
    /// Connect with TLS (encrypted). The port must be the game's TLS port.
    pub tls: bool,
    /// With TLS, accept any certificate (e.g. self-signed). Still encrypted,
    /// but the server's identity is not checked.
    pub tls_accept_any_certificate: bool,
    /// Used in addition to the global aliases/triggers (these come first).
    pub aliases: Vec<Alias>,
    pub triggers: Vec<Trigger>,
    /// Characters that can log in automatically. Their passwords are in
    /// the OS password vault (see `config::credentials`), not here.
    pub characters: Vec<Character>,
    /// Side-panel tabs, pop-out windows and status bars for this game.
    pub layout: GameLayout,
}

/// A character on a profile's server, for automatic login.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Character {
    /// The name typed at the login prompt.
    pub name: String,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            name: "New profile".into(),
            host: String::new(),
            port: 23,
            encoding: None,
            log_sessions: false,
            tls: false,
            tls_accept_any_certificate: false,
            aliases: Vec::new(),
            triggers: Vec::new(),
            characters: Vec::new(),
            layout: GameLayout::default(),
        }
    }
}

impl Profile {
    pub fn new(name: &str, host: &str, port: u16) -> Self {
        Self {
            name: name.into(),
            host: host.into(),
            port,
            ..Self::default()
        }
    }

    /// `host:port`.
    pub fn address(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }
}
