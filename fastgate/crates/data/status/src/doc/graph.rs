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
    /// The builds that served more than one target, in the order they started. `None`: not
    /// recorded, so each build is only known as time of a target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub builds: Option<Vec<SharedBuild>>,
}

/// A build that one target of the run made and others used too.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedBuild {
    /// The target that made it, in whose time it is.
    pub made_by: String,
    /// What it built, by name. Empty: all there is.
    pub packages: Vec<String>,
    /// `passed` or `failed`.
    pub status: String,
    pub start_ms: u64,
    pub wall_ms: u64,
    /// `None`: nothing counted it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_ms: Option<u64>,
    /// The other targets that used it, by name.
    pub users: Vec<BuildUser>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildUser {
    pub target: String,
    /// How long it waited for the build.
    pub waited_ms: u64,
}

impl SharedBuild {
    pub fn end_ms(&self) -> u64 {
        self.start_ms.saturating_add(self.wall_ms)
    }

    /// `api, web`, or the first of them and how many more there are.
    pub fn title(&self) -> String {
        match self.packages.as_slice() {
            [] => "all packages".into(),
            [one, more @ ..] if more.len() > 1 => format!("{one} and {} more", more.len()),
            few => few.join(", "),
        }
    }

    /// `the build of api and web`.
    pub fn in_words(&self) -> String {
        match self.packages.as_slice() {
            [] => "the build of all packages".into(),
            [one] => format!("the build of {one}"),
            [one, two] => format!("the build of {one} and {two}"),
            _ => format!("the build of {}", self.title()),
        }
    }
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
