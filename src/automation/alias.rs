//! Aliases: short commands that expand into longer ones.
//!
//! * **Word aliases** (`regex = false`) match when the command's first word
//!   equals the pattern. In the expansion, `$1`…`$9` are the following
//!   words and `$*` is everything after the alias. If the expansion uses no
//!   `$` placeholder, the arguments are appended.
//! * **Regex aliases** match the whole command; `$0` is the whole match and
//!   `$1`… are capture groups.
//!
//! Expansions may contain the command separator (`;` by default) to send
//! several commands, and may use other aliases (up to a fixed depth).

use regex::Regex;
use serde::{Deserialize, Serialize};

/// A user-defined alias, as stored in settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Alias {
    pub enabled: bool,
    pub pattern: String,
    pub expansion: String,
    pub regex: bool,
}

impl Default for Alias {
    fn default() -> Self {
        Self {
            enabled: true,
            pattern: String::new(),
            expansion: String::new(),
            regex: false,
        }
    }
}

enum Matcher {
    Word(String),
    Regex(Regex),
}

/// Compiled, enabled aliases, ready to match.
#[derive(Default)]
pub struct AliasSet {
    aliases: Vec<(Matcher, String)>,
    /// Problems found while compiling (e.g. invalid regexes).
    pub errors: Vec<String>,
}

impl std::fmt::Debug for AliasSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AliasSet")
            .field("count", &self.aliases.len())
            .field("errors", &self.errors)
            .finish()
    }
}

impl AliasSet {
    /// Compiles every enabled alias from the given lists, in order (earlier
    /// lists win when two aliases match).
    pub fn new<'a>(lists: impl IntoIterator<Item = &'a [Alias]>) -> Self {
        let mut set = Self::default();
        for alias in lists.into_iter().flatten() {
            if !alias.enabled || alias.pattern.trim().is_empty() {
                continue;
            }
            let matcher = if alias.regex {
                match Regex::new(&alias.pattern) {
                    Ok(regex) => Matcher::Regex(regex),
                    Err(error) => {
                        set.errors
                            .push(format!("alias /{}/: {error}", alias.pattern));
                        continue;
                    }
                }
            } else {
                Matcher::Word(alias.pattern.trim().to_string())
            };
            set.aliases.push((matcher, alias.expansion.clone()));
        }
        set
    }

    pub fn len(&self) -> usize {
        self.aliases.len()
    }

    pub fn is_empty(&self) -> bool {
        self.aliases.is_empty()
    }

    /// Expands `command` with the first matching alias. `None` if no alias
    /// matches.
    pub fn expand_once(&self, command: &str) -> Option<String> {
        for (matcher, expansion) in &self.aliases {
            match matcher {
                Matcher::Word(word) => {
                    let trimmed = command.trim_start();
                    let (first, rest) = match trimmed.find(char::is_whitespace) {
                        Some(split) => (&trimmed[..split], trimmed[split..].trim()),
                        None => (trimmed, ""),
                    };
                    if first == word {
                        let words: Vec<&str> = rest.split_whitespace().collect();
                        return Some(substitute(expansion, rest, &words, None));
                    }
                }
                Matcher::Regex(regex) => {
                    if let Some(captures) = regex.captures(command) {
                        let groups: Vec<&str> = captures
                            .iter()
                            .map(|group| group.map_or("", |m| m.as_str()))
                            .collect();
                        return Some(substitute(expansion, "", &groups[1..], Some(groups[0])));
                    }
                }
            }
        }
        None
    }
}

/// Replaces `$*`, `$0`…`$9` and `$$`. Without any placeholder, a non-empty
/// `rest` is appended (word aliases only).
pub(crate) fn substitute(template: &str, rest: &str, args: &[&str], whole: Option<&str>) -> String {
    let mut out = String::new();
    let mut used = false;
    let mut chars = template.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '$' {
            out.push(ch);
            continue;
        }
        match chars.peek().copied() {
            Some('$') => {
                chars.next();
                out.push('$');
            }
            Some('*') => {
                chars.next();
                used = true;
                out.push_str(rest);
            }
            Some(digit @ '0'..='9') => {
                chars.next();
                used = true;
                let index = digit as usize - '0' as usize;
                let value = if index == 0 {
                    whole.unwrap_or(rest)
                } else {
                    args.get(index - 1).copied().unwrap_or("")
                };
                out.push_str(value);
            }
            _ => out.push('$'),
        }
    }
    if !used && whole.is_none() && !rest.is_empty() {
        out.push(' ');
        out.push_str(rest);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alias(pattern: &str, expansion: &str, regex: bool) -> Alias {
        Alias {
            pattern: pattern.into(),
            expansion: expansion.into(),
            regex,
            ..Alias::default()
        }
    }

    fn set(aliases: &[Alias]) -> AliasSet {
        AliasSet::new([aliases])
    }

    #[test]
    fn word_alias_with_and_without_placeholders() {
        let s = set(&[
            alias("k", "kill", false),
            alias("gt", "tell $1 $2 says hi", false),
        ]);
        assert_eq!(s.expand_once("k rat").as_deref(), Some("kill rat"));
        assert_eq!(s.expand_once("k").as_deref(), Some("kill"));
        assert_eq!(
            s.expand_once("gt bob alice").as_deref(),
            Some("tell bob alice says hi")
        );
        assert_eq!(s.expand_once("kill rat"), None);
        assert_eq!(s.expand_once("kx"), None);
    }

    #[test]
    fn star_and_dollar_escapes() {
        let s = set(&[alias("say2", "say $* and $*; costs $$5", false)]);
        assert_eq!(
            s.expand_once("say2 hello there").as_deref(),
            Some("say hello there and hello there; costs $5")
        );
    }

    #[test]
    fn regex_alias_captures() {
        let s = set(&[alias(r"^tt (\w+) (.*)$", "tell $1 $2", true)]);
        assert_eq!(
            s.expand_once("tt bob how are you").as_deref(),
            Some("tell bob how are you")
        );
        assert_eq!(s.expand_once("tell bob"), None);
    }

    #[test]
    fn disabled_and_invalid_aliases_are_skipped() {
        let mut off = alias("x", "y", false);
        off.enabled = false;
        let s = set(&[off, alias("(", "bad", true)]);
        assert!(s.is_empty());
        assert_eq!(s.errors.len(), 1);
    }

    #[test]
    fn earlier_lists_win() {
        let profile = [alias("k", "kill", false)];
        let global = [alias("k", "kick", false)];
        let s = AliasSet::new([&profile[..], &global[..]]);
        assert_eq!(s.expand_once("k").as_deref(), Some("kill"));
    }
}
