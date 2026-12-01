//! Client-side automation: aliases, triggers, command history and input
//! processing. Pure logic, no I/O; the UI decides when to apply it.

pub mod alias;
pub mod history;
pub mod input;
pub mod trigger;

pub use alias::{Alias, AliasSet};
pub use history::History;
pub use input::{expand_input, split_commands};
pub use trigger::{Highlight, RateLimiter, Trigger, TriggerOutcome, TriggerSet};
