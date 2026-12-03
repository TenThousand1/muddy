//! Character passwords, kept in the operating system's own password vault
//! (Windows Credential Manager, the Secret Service on Linux, the macOS
//! Keychain) through the `keyring` crate. Never written to `settings.toml`,
//! logs or synced maps.
//!
//! Passwords are filed under the server and character, not the profile
//! name, so renaming a profile keeps them.

use keyring::Entry;

/// The vault's "service" for every Muddy password.
const SERVICE: &str = "Muddy";

/// The vault account for a character: `host:port/name`, lower case.
pub fn account(host: &str, port: u16, character: &str) -> String {
    format!(
        "{}:{port}/{}",
        host.trim().to_lowercase(),
        character.trim().to_lowercase()
    )
}

fn entry(host: &str, port: u16, character: &str) -> Result<Entry, String> {
    Entry::new(SERVICE, &account(host, port, character))
        .map_err(|error| format!("password vault: {error}"))
}

/// Saves (or replaces) a character's password.
pub fn save_password(host: &str, port: u16, character: &str, password: &str) -> Result<(), String> {
    entry(host, port, character)?
        .set_password(password)
        .map_err(|error| format!("password vault: {error}"))
}

/// The character's saved password; `Ok(None)` if none is saved.
pub fn password(host: &str, port: u16, character: &str) -> Result<Option<String>, String> {
    match entry(host, port, character)?.get_password() {
        Ok(password) => Ok(Some(password)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(error) => Err(format!("password vault: {error}")),
    }
}

/// Removes a saved password (nothing happens if there is none).
pub fn forget_password(host: &str, port: u16, character: &str) -> Result<(), String> {
    match entry(host, port, character)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(error) => Err(format!("password vault: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use super::account;

    #[test]
    fn accounts_name_the_server_and_character() {
        assert_eq!(
            account(" Mud.Example.com ", 2000, " Hero "),
            "mud.example.com:2000/hero"
        );
        assert_ne!(account("a.org", 23, "x"), account("a.org", 24, "x"));
    }
}
