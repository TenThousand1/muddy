//! Command history with shell-style Up/Down navigation.

use std::collections::VecDeque;

#[derive(Debug, Clone)]
pub struct History {
    entries: VecDeque<String>,
    max: usize,
    /// Index into `entries` while browsing; `None` when not browsing.
    cursor: Option<usize>,
    /// What was in the input box before browsing started.
    draft: String,
}

impl Default for History {
    fn default() -> Self {
        Self::new(500)
    }
}

impl History {
    pub fn new(max: usize) -> Self {
        Self {
            entries: VecDeque::new(),
            max: max.max(1),
            cursor: None,
            draft: String::new(),
        }
    }

    /// Records a sent command. Blank commands and repeats of the previous
    /// command are not stored. Ends browsing.
    pub fn push(&mut self, command: &str) {
        self.cursor = None;
        if command.trim().is_empty() || self.entries.back().is_some_and(|last| last == command) {
            return;
        }
        self.entries.push_back(command.to_string());
        while self.entries.len() > self.max {
            self.entries.pop_front();
        }
    }

    /// Older entry (Up). `current` is the input box text, kept as the draft
    /// when browsing starts.
    pub fn older(&mut self, current: &str) -> Option<String> {
        let index = match self.cursor {
            None => {
                if self.entries.is_empty() {
                    return None;
                }
                self.draft = current.to_string();
                self.entries.len() - 1
            }
            Some(0) => 0,
            Some(i) => i - 1,
        };
        self.cursor = Some(index);
        self.entries.get(index).cloned()
    }

    /// Newer entry (Down); past the newest returns the draft.
    pub fn newer(&mut self) -> Option<String> {
        let index = self.cursor?;
        if index + 1 < self.entries.len() {
            self.cursor = Some(index + 1);
            self.entries.get(index + 1).cloned()
        } else {
            self.cursor = None;
            Some(std::mem::take(&mut self.draft))
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn entries(&self) -> impl Iterator<Item = &String> {
        self.entries.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browse_up_and_down_with_draft() {
        let mut h = History::default();
        for c in ["look", "north", "look"] {
            h.push(c);
        }
        assert_eq!(h.older("typing").as_deref(), Some("look"));
        assert_eq!(h.older("").as_deref(), Some("north"));
        assert_eq!(h.older("").as_deref(), Some("look"));
        assert_eq!(h.older("").as_deref(), Some("look")); // stays at oldest
        assert_eq!(h.newer().as_deref(), Some("north"));
        assert_eq!(h.newer().as_deref(), Some("look"));
        assert_eq!(h.newer().as_deref(), Some("typing"));
        assert_eq!(h.newer(), None);
    }

    #[test]
    fn skips_blanks_and_repeats_and_caps_size() {
        let mut h = History::new(2);
        for c in ["a", "a", "", "  ", "b", "c"] {
            h.push(c);
        }
        assert_eq!(h.entries().cloned().collect::<Vec<_>>(), ["b", "c"]);
    }

    #[test]
    fn empty_history() {
        let mut h = History::default();
        assert_eq!(h.older("x"), None);
        assert_eq!(h.newer(), None);
    }
}
