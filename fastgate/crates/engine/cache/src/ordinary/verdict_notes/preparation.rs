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
    /// The first few consumers whose look gave no revision, when the outcome is unproven.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unverified: Vec<Unverified>,
    /// How many consumers lack a revision, the ones `unverified` names included.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub unverified_count: usize,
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
            PreparationOutcome::Retried => "The steps ran again.",
            PreparationOutcome::Unproven => "The inputs could not be verified.",
        };
        let step = self.step.escape_debug();
        let mut details = vec![match self.count {
            0 => "path details unavailable".to_owned(),
            1 => "1 path".to_owned(),
            n => format!("{n} paths"),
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
        let mut lacking: Vec<_> = self
            .unverified
            .iter()
            .map(|row| format!("`{}` {}", row.target.escape_debug(), row.why))
            .collect();
        if let Some(more) = self.unverified_count.checked_sub(lacking.len())
            && more > 0
        {
            lacking.push(format!("{more} more"));
        }
        let lacking = match lacking.is_empty() {
            true => String::new(),
            false => format!(" No evidence for {}.", lacking.join("; ")),
        };
        format!(
            "{what} {when} shared preparation starting at `{step}` ({paths}).{lacking} {action} {}",
            self.remedy
        )
    }
}
