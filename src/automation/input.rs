//! Turning what the user typed into the commands sent to the server:
//! splitting on the command separator and expanding aliases.

use super::alias::AliasSet;

/// Deepest alias-within-alias expansion.
pub const MAX_ALIAS_DEPTH: usize = 10;
/// Most commands one input line may produce.
pub const MAX_COMMANDS: usize = 100;

/// Splits on `separator` (e.g. `;`). `\` before the separator keeps it
/// literally. An empty separator disables splitting.
pub fn split_commands(input: &str, separator: &str) -> Vec<String> {
    if separator.is_empty() {
        return vec![input.to_string()];
    }
    let mut commands = Vec::new();
    let mut current = String::new();
    let mut rest = input;
    while !rest.is_empty() {
        if let Some(after) = rest
            .strip_prefix('\\')
            .and_then(|r| r.strip_prefix(separator))
        {
            current.push_str(separator);
            rest = after;
        } else if let Some(after) = rest.strip_prefix(separator) {
            commands.push(std::mem::take(&mut current));
            rest = after;
        } else {
            let ch = rest.chars().next().expect("not empty");
            current.push(ch);
            rest = &rest[ch.len_utf8()..];
        }
    }
    commands.push(current);
    commands
}

/// Splits and alias-expands one line of input. Errors if expansion recurses
/// too deeply or produces too many commands (usually an alias loop).
pub fn expand_input(
    input: &str,
    aliases: &AliasSet,
    separator: &str,
) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    expand_into(input, aliases, separator, 0, &mut out)?;
    Ok(out)
}

fn expand_into(
    input: &str,
    aliases: &AliasSet,
    separator: &str,
    depth: usize,
    out: &mut Vec<String>,
) -> Result<(), String> {
    if depth > MAX_ALIAS_DEPTH {
        return Err(format!(
            "alias expansion deeper than {MAX_ALIAS_DEPTH} levels (alias loop?)"
        ));
    }
    for command in split_commands(input, separator) {
        match aliases.expand_once(&command) {
            Some(expanded) => expand_into(&expanded, aliases, separator, depth + 1, out)?,
            None => out.push(command),
        }
        if out.len() > MAX_COMMANDS {
            return Err(format!("more than {MAX_COMMANDS} commands from one line"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::automation::alias::Alias;

    fn aliases(list: &[(&str, &str)]) -> AliasSet {
        let list: Vec<Alias> = list
            .iter()
            .map(|(p, e)| Alias {
                pattern: p.to_string(),
                expansion: e.to_string(),
                ..Alias::default()
            })
            .collect();
        AliasSet::new([list.as_slice()])
    }

    #[test]
    fn splits_on_separator_with_escape() {
        assert_eq!(split_commands("n;e;;s", ";"), ["n", "e", "", "s"]);
        assert_eq!(split_commands(r"say a\;b;n", ";"), ["say a;b", "n"]);
        assert_eq!(split_commands("a;b", ""), ["a;b"]);
        assert_eq!(split_commands("say ⚔;n", ";"), ["say ⚔", "n"]);
        assert_eq!(split_commands("", ";"), [""]);
    }

    #[test]
    fn expands_nested_aliases_and_separators() {
        let set = aliases(&[("go", "n;e;loot"), ("loot", "get all;k")]);
        assert_eq!(
            expand_input("go;say done", &set, ";").unwrap(),
            ["n", "e", "get all", "k", "say done"]
        );
    }

    #[test]
    fn alias_loops_are_stopped() {
        let set = aliases(&[("a", "b"), ("b", "a")]);
        assert!(expand_input("a", &set, ";").is_err());
        let set = aliases(&[("boom", "x;boom;boom")]);
        assert!(expand_input("boom", &set, ";").is_err());
    }

    #[test]
    fn plain_input_is_unchanged() {
        let set = aliases(&[]);
        assert_eq!(expand_input("look", &set, ";").unwrap(), ["look"]);
        assert_eq!(expand_input("", &set, ";").unwrap(), [""]);
    }
}
