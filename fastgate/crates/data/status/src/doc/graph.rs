//! What the targets of a run needed, so that a view can draw which work led to which.

use serde::{Deserialize, Serialize};

/// The order in which a run's work could go. Moments count from the run's start.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunGraph {
    /// The scripts that ran, in the order they started. A run that was stopped does not say them.
    pub scripts: Vec<ScriptCost>,
    /// Each target it was to run, whatever became of it. One that is neither among the run's
    /// targets nor among its reused ones did not run.
    pub targets: Vec<TargetNeeds>,
    /// What a gate's lint, typecheck and check did one by one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub units: Vec<UnitCost>,
    /// How long it waited for a free build folder, because other runs held every one. `None`: it
    /// did not wait for one that it knows of.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder_wait_ms: Option<u64>,
}

/// One script that ran for the targets that need it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptCost {
    /// Whom it ran for: `test`, or a gate's `lint`, `typecheck` or `check`.
    pub kind: String,
    pub name: String,
    /// `passed` or `failed`.
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_ms: Option<u64>,
    pub wall_ms: u64,
    /// How long it waited until the machine had room to start it, which its time leaves out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waited_ms: Option<u64>,
}

/// What one target needed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetNeeds {
    /// `test`, `lint`, `typecheck` or `check`.
    pub kind: String,
    pub target: String,
    /// The scripts, by name. `None`: not recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needs: Option<Vec<String>>,
    /// When its first red result was sure. `None` for a target with none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_red_ms: Option<u64>,
}

/// One of a gate's checks, such as one linter in one folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnitCost {
    /// The gate's step: `lint`, `typecheck` or `check`.
    pub kind: String,
    pub name: String,
    pub status: String,
    /// An earlier pass answered it. Its time is then that of the run that earned the pass.
    pub reused: bool,
    /// `None` when it never started, or is not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wall_ms: Option<u64>,
}
