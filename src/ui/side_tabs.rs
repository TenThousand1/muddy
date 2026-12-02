//! Which side-panel tabs (Status and capture panels such as Chat) are
//! showing. Tabs are toggles, so several can show at once, stacked.

use std::collections::BTreeSet;

/// The status tab's name.
pub const STATUS: &str = "Status";
/// The map tab's name.
pub const MAP: &str = "Map";

/// The tabs to show: the saved choice, limited to tabs that exist right
/// now, in `available` order. Never empty while any tab exists: with
/// nothing chosen it falls back to the first tab.
pub fn effective(shown: &BTreeSet<String>, available: &[String]) -> Vec<String> {
    let chosen: Vec<String> = available
        .iter()
        .filter(|tab| shown.contains(*tab))
        .cloned()
        .collect();
    if chosen.is_empty() {
        available.first().cloned().into_iter().collect()
    } else {
        chosen
    }
}

/// Turns a tab on or off. Turning off the only visible tab does nothing,
/// so the panel never goes blank.
pub fn toggle(shown: &mut BTreeSet<String>, tab: &str, available: &[String]) {
    let visible = effective(shown, available);
    if visible.iter().any(|t| t == tab) {
        if visible.len() > 1 {
            shown.remove(tab);
        }
    } else {
        // Make the fallback choice explicit before adding to it.
        shown.extend(visible);
        shown.insert(tab.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tabs(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    fn set(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    #[test]
    fn shows_saved_tabs_that_exist_in_order() {
        let available = tabs(&["Status", "Chat", "Tells"]);
        assert_eq!(
            effective(&set(&["Tells", "Status", "Gone"]), &available),
            ["Status", "Tells"]
        );
    }

    #[test]
    fn falls_back_to_the_first_tab() {
        let available = tabs(&["Status", "Chat"]);
        assert_eq!(effective(&set(&[]), &available), ["Status"]);
        assert_eq!(effective(&set(&["Gone"]), &tabs(&["Chat"])), ["Chat"]);
        assert!(effective(&set(&["Status"]), &[]).is_empty());
    }

    #[test]
    fn toggling_adds_and_removes_but_never_empties() {
        let available = tabs(&["Status", "Chat"]);
        let mut shown = set(&["Status"]);
        toggle(&mut shown, "Chat", &available);
        assert_eq!(effective(&shown, &available), ["Status", "Chat"]);
        toggle(&mut shown, "Status", &available);
        assert_eq!(effective(&shown, &available), ["Chat"]);
        // The last visible tab stays on.
        toggle(&mut shown, "Chat", &available);
        assert_eq!(effective(&shown, &available), ["Chat"]);
    }

    #[test]
    fn toggling_from_the_fallback_keeps_it() {
        // Nothing saved yet: Status shows by fallback. Adding Chat keeps it.
        let available = tabs(&["Status", "Chat"]);
        let mut shown = BTreeSet::new();
        toggle(&mut shown, "Chat", &available);
        assert_eq!(effective(&shown, &available), ["Status", "Chat"]);
    }
}
