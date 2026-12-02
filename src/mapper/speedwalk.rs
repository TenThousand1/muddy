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

/// Where an imported route begins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouteStart {
    /// Where the page's directions begin: the city's recall point, or a
    /// spot reached from it by the page's start walk (Geneva's West Gate).
    PageStart,
    /// The city's recall point itself (a `Name [City Recall]:` route).
    Recall,
    /// Somewhere else, named on the page (`[Ticket to Calais]`).
    Elsewhere(String),
}

/// One route read from a directions page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedRoute {
    pub name: String,
    /// Level range, if the page gives one.
    pub levels: Option<String>,
    pub start: RouteStart,
    /// The walk itself, from its start.
    pub steps: Vec<String>,
}

impl ImportedRoute {
    /// The location to save: filed in `folder`, beginning with `recall`
    /// when `recall` is set (routes that start at the city's recall
    /// point), and with the page's `start_walk` before routes that begin
    /// where the page's directions begin.
    pub fn to_location(&self, folder: &str, recall: bool, start_walk: &[String]) -> Location {
        let mut commands = Vec::new();
        let mut note = Vec::new();
        if let Some(levels) = &self.levels {
            note.push(format!("Levels {levels}"));
        }
        match &self.start {
            RouteStart::Elsewhere(place) => note.push(format!("Starts at {place}")),
            start => {
                if recall {
                    commands.push("recall".to_string());
                } else if !folder.trim().is_empty() {
                    note.push(format!("Starts at {} recall", folder.trim()));
                }
                if *start == RouteStart::PageStart {
                    commands.extend(start_walk.iter().cloned());
                }
            }
        }
        commands.extend(self.steps.iter().cloned());
        Location {
            name: self.name.clone(),
            from: None,
            to: None,
            commands,
            note: note.join(". "),
            folder: folder.trim().to_string(),
        }
    }
}

/// What [`import_directions`] found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Imported {
    pub routes: Vec<ImportedRoute>,
    /// Lines that looked like routes but could not be read, with why.
    pub problems: Vec<String>,
    /// The city the page is for, if it says (`Keywords: geneva_dirs`, or
    /// `[Geneva Recall]`).
    pub city: Option<String>,
    /// The speedwalk from the city's recall point to where the page's
    /// directions begin, when the page gives one, e.g.
    /// `(From West Gate, [Geneva Recall] 2sw (open west) w)`.
    pub start_walk: Option<String>,
}

/// Reads a directions help page. Understood:
///
/// * `(1-10)   Holy Grove   - 2s9en`: an optional level range, the name,
///   ` - `, then the speedwalk;
/// * a speedwalk starting with `[Somewhere]`: a route that starts there;
/// * a line of just `- ...` continuing the previous route's speedwalk;
/// * `Name:` on one line and its speedwalk on the next (`Name [City
///   Recall]:` starts at the recall point itself);
/// * `(From West Gate, [Geneva Recall] 2sw (open west) w)`: the walk from
///   recall to where the other routes begin;
/// * `Keywords: geneva_dirs`: the city's name.
///
/// [`ImportedRoute::to_location`] then decides the folder, whether to
/// begin with `recall`, and adds the start walk.
pub fn import_directions(page: &str) -> Imported {
    let entry = Regex::new(r"^\s*(?:\(([^)]*)\)\s*)?(.+?)\s+-\s+(.+?)\s*$").expect("valid regex");
    let continuation = Regex::new(r"^\s*-\s+(.+?)\s*$").expect("valid regex");
    let heading = Regex::new(r"^\s*([^-()]+?):\s*$").expect("valid regex");
    let start = Regex::new(r"^\[([^\]]*)\]\s*(.*)$").expect("valid regex");
    let keywords = Regex::new(r"(?i)^\s*keywords:\s*([a-z]+)_").expect("valid regex");
    let recall_city = Regex::new(r"(?i)\[?\b([a-z]+)\s+recall\b").expect("valid regex");
    let page_start =
        Regex::new(r"(?i)\bfrom\b.*\[[^\]]*recall\]\s*(.+?)\)?\s*$").expect("valid regex");

    let mut city = None;
    let mut start_walk = None;
    for line in page.lines() {
        if city.is_none()
            && let Some(caps) = keywords.captures(line)
        {
            let word = caps[1].to_lowercase();
            let mut letters = word.chars();
            city = letters
                .next()
                .map(|first| first.to_uppercase().collect::<String>() + letters.as_str());
        }
        if start_walk.is_none()
            && let Some(caps) = page_start.captures(line)
            && expand(&caps[1]).is_ok()
        {
            start_walk = Some(caps[1].trim().to_string());
        }
    }
    if city.is_none() {
        city = page.lines().find_map(|line| {
            recall_city
                .captures(line)
                .map(|caps| caps[1].to_string())
                .filter(|name| !name.eq_ignore_ascii_case("from"))
        });
    }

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

    let mut imported = Imported {
        city,
        start_walk,
        ..Imported::default()
    };
    for (name, levels, walk) in found {
        let (start_at, walk) = match start.captures(walk.trim()) {
            Some(caps) => (
                RouteStart::Elsewhere(caps[1].trim().to_string()),
                caps[2].to_string(),
            ),
            None if name.to_lowercase().contains("recall]") => (RouteStart::Recall, walk),
            None => (RouteStart::PageStart, walk),
        };
        match expand(&walk) {
            Ok(steps) => imported.routes.push(ImportedRoute {
                name,
                levels: levels.filter(|l| l.chars().any(|c| c.is_ascii_digit())),
                start: start_at,
                steps,
            }),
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

    /// A city page whose directions begin at a gate, a walk from recall.
    const CITY_PAGE: &str = "
Keywords: harbor_directions harbor_dirs

Getting to The Ports:
Quay [Harbor Recall]:
2sw (open west) w3s
Harbor Directions: (From West Gate, [Harbor Recall] 2sw (open west) w)

(1-10)   Dunes                  - 2s2es
(40-60)  Far Town               - [Old Town South Gate] 5s4w
";

    #[test]
    fn city_pages_give_a_folder_and_a_start_walk() {
        let imported = import_directions(CITY_PAGE);
        assert_eq!(imported.city.as_deref(), Some("Harbor"));
        assert_eq!(imported.start_walk.as_deref(), Some("2sw (open west) w"));
        let walk = expand(imported.start_walk.as_deref().unwrap()).unwrap();
        let route = |name: &str| imported.routes.iter().find(|r| r.name == name).unwrap();

        // From the gate: the start walk goes first; recall only if asked.
        let dunes = route("Dunes").to_location("Harbor", false, &walk);
        assert_eq!(dunes.folder, "Harbor");
        assert_eq!(
            dunes.commands[..5],
            ["south", "south", "west", "open west", "west"]
        );
        assert_eq!(dunes.commands.len(), 5 + 5);
        assert_eq!(dunes.note, "Levels 1-10. Starts at Harbor recall");
        let dunes = route("Dunes").to_location("Harbor", true, &walk);
        assert_eq!(dunes.commands[0], "recall");
        assert_eq!(dunes.note, "Levels 1-10");

        // From recall itself: no start walk.
        let quay = route("Quay [Harbor Recall]");
        assert_eq!(quay.start, RouteStart::Recall);
        // 2sw (open west) w3s: s s w, open west, w, s s s.
        assert_eq!(quay.to_location("Harbor", false, &walk).commands.len(), 8);

        // From somewhere named: neither recall nor the start walk.
        let far = route("Far Town").to_location("Harbor", true, &walk);
        assert_eq!(far.commands[0], "south");
        assert_eq!(far.note, "Levels 40-60. Starts at Old Town South Gate");
    }

    #[test]
    fn reads_a_directions_page() {
        let imported = import_directions(PAGE);
        assert_eq!(imported.city.as_deref(), Some("Town"));
        assert_eq!(imported.start_walk, None);
        let names: Vec<&str> = imported.routes.iter().map(|r| r.name.as_str()).collect();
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
                .find(|r| r.name == name)
                .unwrap()
                .to_location("Town", true, &[])
        };

        let lake = route("Quiet Lake");
        assert_eq!(lake.commands[0], "recall");
        assert_eq!(lake.commands.len(), 1 + 11);
        assert_eq!(lake.note, "Levels 5-15");
        assert_eq!(lake.folder, "Town");

        assert_eq!(route("Bell Tower").commands[6..], ["open south", "south"]);
        assert_eq!(
            route("Pier [Town Recall]").commands.last().unwrap(),
            "buy ticket"
        );

        // Starts elsewhere: no recall, and the note says where.
        let far = route("Far City");
        assert_eq!(far.commands[0], "south");
        assert_eq!(far.note, "Levels 35-50. Starts at Ticket to Harbor");

        // Continued on the next line; no level note for "xx-xxx".
        let hills = route("Far Hills [West Gate]");
        assert_eq!(hills.commands.last().unwrap(), "south");
        assert!(hills.commands.contains(&"open gate".to_string()));
        assert_eq!(hills.note, "Starts at Ticket to Harbor");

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
