//! Pure selection: the rule model, the path matcher, and the targets a change selects, each with its reason.
//!
//! [`model`] is the contract the config loader builds. This crate validates it, matches paths
//! against it and selects targets from changed paths. It does no I/O, so every rule is testable
//! with plain data.

pub mod model;

pub use model::{
    GroupEdges, Model, Name, Pattern, Rule, RuleAction, RuleOrigin, Rung, SelectionKind, Target,
    Tier,
};

#[cfg(test)]
mod tests {
    #[test]
    fn package_name_is_wired() {
        assert_eq!(env!("CARGO_PKG_NAME"), "fast-gate-select");
    }
}
