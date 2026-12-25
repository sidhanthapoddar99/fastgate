//! Bounded evidence of input movement while shared steps ran.
//! This note only explains a decision made from the full snapshots.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PreparationOutcome {
    Blocked,
    Retried,
    Unproven,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PreparationChange {
    pub step: String,
    pub outcome: PreparationOutcome,
    pub count: usize,
    pub paths: Vec<String>,
    pub protected: usize,
    pub removed: usize,
    pub remedy: String,
    /// The first few consumers whose look gave no revision, when the outcome is unproven, each
    /// with why on each side of the steps that lacks one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unverified: Vec<Unverified>,
    /// How many consumers lack a revision, the ones `unverified` names included.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub unverified_count: usize,
    /// Why no changed path is named, when none is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unnamed: Option<String>,
}

/// A consumer whose look gave no revision, and why.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Unverified {
    pub target: String,
    pub why: String,
}

fn is_zero(count: &usize) -> bool {
    *count == 0
}

impl PreparationChange {
    /// The first step identifies the recipe. A concurrent writer could
    /// have made the change, so do not attribute it to that step.
    pub fn message(&self) -> String {
        self.describe("during")
    }

    pub fn at_handoff(&self) -> String {
        self.describe("since")
    }

    fn describe(&self, when: &str) -> String {
        let action = match self.outcome {
            PreparationOutcome::Blocked => "The consumer could not start.",
            PreparationOutcome::Retried => "The recipes ran again.",
            PreparationOutcome::Unproven => "The inputs could not be verified.",
        };
        let step = self.step.escape_debug();
        let mut details = vec![match (self.count, &self.unnamed) {
            (0, Some(why)) => format!("no path named: {why}"),
            (0, None) => "path details unavailable".to_owned(),
            (1, _) => "1 path".to_owned(),
            (n, _) => format!("{n} paths"),
        }];
        details.extend(
            self.paths
                .iter()
                .map(|path| format!("`{}`", path.escape_debug())),
        );
        if self.removed != 0 {
            details.push(format!("{} removed", self.removed));
        }
        if self.protected != 0 {
            details.push(format!("{} protected", self.protected));
        }
        let what = if self.outcome == PreparationOutcome::Unproven {
            "incomplete evidence"
        } else {
            "inputs changed"
        };
        let paths = details.join(", ");
        let mut lacking: String = self
            .unverified
            .iter()
            .map(|row| {
                format!(
                    " No evidence for `{}` {}.",
                    row.target.escape_debug(),
                    row.why
                )
            })
            .collect();
        match self.unverified_count.saturating_sub(self.unverified.len()) {
            0 => {}
            1 => lacking.push_str(" No evidence for 1 more consumer."),
            more => lacking.push_str(&format!(" No evidence for {more} more consumers.")),
        }
        format!(
            "{what} {when} shared preparation starting at `{step}` ({paths}).{lacking} {action} {}",
            self.remedy
        )
    }
}
