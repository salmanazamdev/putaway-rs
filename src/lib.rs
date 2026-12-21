//! Putaway is a local-first file organizer built around projects and rules.
//!
//! The core is deterministic: the same file, configuration, and active
//! project should always produce the same explained decision. Optional
//! extensions may suggest classifications in the future, but they will never
//! bypass the planner and executor safety layers.

pub mod classifier;
pub mod config;
pub mod duplicates;
pub mod executor;
pub mod history;
pub mod naming;
pub mod planner;
pub mod review;
pub mod scanner;
pub mod state;
pub mod watcher;

/// The product name shown to users.
pub const NAME: &str = "Putaway";

/// The one-line product promise.
pub const TAGLINE: &str = "Files in. Projects sorted. No AI required.";

#[cfg(test)]
mod tests {
    use super::{NAME, TAGLINE};

    #[test]
    fn product_identity_is_stable() {
        assert_eq!(NAME, "Putaway");
        assert_eq!(TAGLINE, "Files in. Projects sorted. No AI required.");
    }
}
