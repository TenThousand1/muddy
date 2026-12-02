//! Speedwalk strings and MUD "directions" help pages.
//!
//! A speedwalk is the shorthand MUD help files use for routes: a count
//! repeats the direction after it (`2s6e3n` is south twice, east six times,
//! north three times) and text in parentheses is a command to type at that
//! point (`(open south)`). Only the six one-letter directions are used, as
//! on ROM-style MUDs without diagonals, so `sw` is south then west.
//!
//! [`import_directions`] turns a whole directions help page into saved
//! routes ([`Location`]s).

use regex::Regex;

use super::Location;

/// Longest repeat count accepted for one direction.
const MAX_COUNT: u32 = 99;

/// Expands a speedwalk into commands: `2s(open north)n` gives `south`,
/// `south`, `open north`, `north`. Spaces are ignored outside parentheses.
pub fn expand(text: &str) -> Result<Vec<String>, String> {
    let mut commands = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
            continue;
        }
        if c == '(' {
            chars.next();
            let mut command = String::new();
            loop {
                match chars.next() {
                    Some(')') => break,
                    Some(c) => command.push(c),
                    None => return Err("a '(' is never closed".into()),
                }
            }
            let command = command.trim();
            if command.is_empty() {
                return Err("empty ( )".into());
            }
            commands.push(command.to_string());
            continue;
        }
        let mut count = 0u32;
        let mut has_count = false;
        while let Some(digit) = chars.peek().and_then(|c| c.to_digit(10)) {
            count = count.saturating_mul(10).saturating_add(digit);
            has_count = true;
            chars.next();
        }
        let Some(letter) = chars.next() else {
            return Err(format!("{count} is not followed by a direction"));
        };
        let direction = match letter.to_ascii_lowercase() {
            'n' => "north",
            's' => "south",
            'e' => "east",
            'w' => "west",
            'u' => "up",
            'd' => "down",
            other => return Err(format!("'{other}' is not a direction (n s e w u d)")),
        };
        let count = if has_count { count } else { 1 };
        if count == 0 || count > MAX_COUNT {
            return Err(format!("{count}{letter}: counts go from 1 to {MAX_COUNT}"));
        }
        commands.extend(std::iter::repeat_n(direction.to_string(), count as usize));
    }
    if commands.is_empty() {
        return Err("nothing to walk".into());
    }
    Ok(commands)
}

/// A typed command that is a speedwalk: `prefix` then something that starts
/// like one (a digit, a direction letter or `(`). `None` means it is an
/// ordinary command (or `prefix` is empty, which turns speedwalks off).
pub fn typed(command: &str, prefix: &str) -> Option<Result<Vec<String>, String>> {
    if prefix.is_empty() {
        return None;
    }
    let rest = command.trim_start().strip_prefix(prefix)?;
    let first = rest.trim_start().chars().next()?;
    let looks_like_one = first.is_ascii_digit() || first == '(' || "nsewudNSEWUD".contains(first);
    looks_like_one.then(|| expand(rest))
}

/// One route read from a directions page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedRoute {
    pub location: Location,
    /// Where the route starts if not from recall (e.g. `Ticket to Calais`).
    pub start: Option<String>,
}

/// What [`import_directions`] found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Imported {
    pub routes: Vec<ImportedRoute>,
    /// Lines that looked like routes but could not be read, with why.
    pub problems: Vec<String>,
}

/// Reads a directions help page. Understood:
///
/// * `(1-10)   Holy Grove   - 2s9en`: an optional level range, the name,
///   ` - `, then the speedwalk;
/// * a speedwalk starting with `[Somewhere]`: a route that starts there
///   instead of at recall;
/// * a line of just `- ...` continuing the previous route's speedwalk;
/// * `Name:` on one line and its speedwalk on the next.
///
/// Routes without a `[start]` begin with `recall`, so they work from
/// anywhere (pages like this give directions from the recall point).
pub fn import_directions(page: &str) -> Imported {
    let entry = Regex::new(r"^\s*(?:\(([^)]*)\)\s*)?(.+?)\s+-\s+(.+?)\s*$").expect("valid regex");
    let continuation = Regex::new(r"^\s*-\s+(.+?)\s*$").expect("valid regex");
    let heading = Regex::new(r"^\s*([^-()]+?):\s*$").expect("valid regex");
    let start = Regex::new(r"^\[([^\]]*)\]\s*(.*)$").expect("valid regex");

    // (name, level range, speedwalk text) before expanding, so a route can
    // be continued on the next line.
    let mut found: Vec<(String, Option<String>, String)> = Vec::new();
    let mut pending_heading: Option<String> = None;
    for line in page.lines() {
        let text = line.trim();
        if text.is_empty() || text.starts_with("[Hit Return") || text.starts_with('*') {
            continue;
        }
        if let Some(caps) = continuation.captures(line)
            && let Some(last) = found.last_mut()
        {
            last.2.push(' ');
            last.2.push_str(&caps[1]);
            pending_heading = None;
            continue;
        }
        if let Some(caps) = entry.captures(line) {
            let levels = caps.get(1).map(|m| m.as_str().trim().to_string());
            found.push((caps[2].trim().to_string(), levels, caps[3].to_string()));
            pending_heading = None;
            continue;
        }
        if let Some(name) = pending_heading.take()
            && expand(start.replace(text, "$2").as_ref()).is_ok()
        {
            found.push((name, None, text.to_string()));
            continue;
        }
        if let Some(caps) = heading.captures(line) {
            pending_heading = Some(caps[1].trim().to_string());
        }
    }

    let mut imported = Imported::default();
    for (name, levels, walk) in found {
        let (start_at, walk) = match start.captures(walk.trim()) {
            Some(caps) => (Some(caps[1].trim().to_string()), caps[2].to_string()),
            None => (None, walk),
        };
        match expand(&walk) {
            Ok(steps) => {
                let mut commands = Vec::with_capacity(steps.len() + 1);
                if start_at.is_none() {
                    commands.push("recall".to_string());
                }
                commands.extend(steps);
                let mut note = Vec::new();
                if let Some(levels) = levels.filter(|l| l.chars().any(|c| c.is_ascii_digit())) {
                    note.push(format!("Levels {levels}"));
                }
                if let Some(start_at) = &start_at {
                    note.push(format!("Starts at {start_at}"));
                }
                imported.routes.push(ImportedRoute {
                    location: Location {
                        name,
                        from: None,
                        to: None,
                        commands,
                        note: note.join(". "),
                    },
                    start: start_at,
                });
            }
            Err(error) => imported.problems.push(format!("{name}: {error}")),
        }
    }
    imported
}

#[cfg(test)]
mod tests {
    use super::*;

    fn steps(text: &str) -> Vec<String> {
        expand(text).unwrap()
    }

    #[test]
    fn counts_repeat_the_next_direction_only() {
        assert_eq!(
            steps("2s6e3n"),
            [
                "south", "south", "east", "east", "east", "east", "east", "east", "north", "north",
                "north"
            ]
        );
        // No diagonals: `sw` is south then west.
        assert_eq!(steps("sw2nw"), ["south", "west", "north", "north", "west"]);
        assert_eq!(
            steps("2s1eu N d"),
            ["south", "south", "east", "up", "north", "down"]
        );
        assert_eq!(steps("12w").len(), 12);
    }

    #[test]
    fn parentheses_are_commands() {
        assert_eq!(
            steps("4s2e (open south) s"),
            [
                "south",
                "south",
                "south",
                "south",
                "east",
                "east",
                "open south",
                "south"
            ]
        );
        assert_eq!(steps("2n(enter rift)"), ["north", "north", "enter rift"]);
    }

    #[test]
    fn bad_speedwalks_say_why() {
        assert!(expand("2x").unwrap_err().contains("not a direction"));
        assert!(expand("3").unwrap_err().contains("not followed"));
        assert!(expand("2s(open").unwrap_err().contains("never closed"));
        assert!(expand("0n").unwrap_err().contains("counts go"));
        assert!(expand("100n").is_err());
        assert!(expand("  ").is_err());
        assert!(expand("()").is_err());
    }

    #[test]
    fn typed_speedwalks_need_the_prefix() {
        assert_eq!(typed(".2s6e3n", ".").unwrap().unwrap().len(), 11);
        assert_eq!(typed("  .n", ".").unwrap().unwrap(), ["north"]);
        assert!(typed(".2x", ".").unwrap().is_err());
        // Ordinary commands, and things that do not start like a speedwalk.
        assert!(typed("2s6e3n", ".").is_none());
        assert!(typed("...", ".").is_none());
        assert!(typed(".", ".").is_none());
        assert!(typed(".hello", ".").is_none());
        // Another prefix, or none at all.
        assert_eq!(typed("#3w", "#").unwrap().unwrap().len(), 3);
        assert!(typed(".3w", "").is_none());
    }

    /// The format of a MUD directions help page (made-up places).
    const PAGE: &str = "
**********************************************************************
Keywords: town_dirs
**********************************************************************

Getting to The Docks:
Pier [Town Recall]:
2sw3e (buy ticket)

Town Directions (From Town Recall):

(1-10)   Old Mill               - 2s4en
(5-15)   Quiet Lake             - 2s6e3n
(20-40)  Bell Tower             - 3s2e (open south) s
(10-20)  Saint Ann's [Outside]  - 2s3wnw2n
[Hit Return to continue]

(35-50)  Far City               - [Ticket to Harbor] 2s5e (open gate) e3s
(55-85)  Beast Pen              - 2s3w2n (enter rift)
(30-50)  Broken                 - 2s4x
(xx-xxx) Far Hills [West Gate]  - [Ticket to Harbor] 2s5e (open gate)
                                - e4se2s

See Also: harbor_directions
";

    #[test]
    fn reads_a_directions_page() {
        let imported = import_directions(PAGE);
        let names: Vec<&str> = imported
            .routes
            .iter()
            .map(|r| r.location.name.as_str())
            .collect();
        assert_eq!(
            names,
            [
                "Pier [Town Recall]",
                "Old Mill",
                "Quiet Lake",
                "Bell Tower",
                "Saint Ann's [Outside]",
                "Far City",
                "Beast Pen",
                "Far Hills [West Gate]",
            ]
        );
        let route = |name: &str| {
            imported
                .routes
                .iter()
                .find(|r| r.location.name == name)
                .unwrap()
        };

        let lake = route("Quiet Lake");
        assert_eq!(lake.location.commands[0], "recall");
        assert_eq!(lake.location.commands.len(), 1 + 11);
        assert_eq!(lake.location.note, "Levels 5-15");
        assert_eq!(lake.start, None);

        assert_eq!(
            route("Bell Tower").location.commands[6..],
            ["open south", "south"]
        );
        assert_eq!(
            route("Pier [Town Recall]")
                .location
                .commands
                .last()
                .unwrap(),
            "buy ticket"
        );

        // Starts elsewhere: no recall, and the note says where.
        let far = route("Far City");
        assert_eq!(far.start.as_deref(), Some("Ticket to Harbor"));
        assert_eq!(far.location.commands[0], "south");
        assert_eq!(
            far.location.note,
            "Levels 35-50. Starts at Ticket to Harbor"
        );

        // Continued on the next line; no level note for "xx-xxx".
        let hills = route("Far Hills [West Gate]");
        assert_eq!(hills.location.commands.last().unwrap(), "south");
        assert!(hills.location.commands.contains(&"open gate".to_string()));
        assert_eq!(hills.location.note, "Starts at Ticket to Harbor");

        assert_eq!(imported.problems.len(), 1);
        assert!(imported.problems[0].starts_with("Broken:"));
    }

    #[test]
    fn nothing_to_import() {
        let imported = import_directions("Just some text.\nSee Also: nothing");
        assert!(imported.routes.is_empty());
        assert!(imported.problems.is_empty());
    }
}
