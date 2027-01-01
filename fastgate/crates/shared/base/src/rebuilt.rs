//! What one Cargo build compiled of a workspace, what it cost and the one reason for it.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rebuilt {
    /// `None` when several things changed, or one that the record does not know.
    pub cause: Option<Cause>,
    /// How many workspace packages it compiled.
    pub packages: u32,
    /// What it wrote to the disk, where the computer counts that.
    pub written_bytes: Option<u64>,
    pub wall_ms: u64,
    /// The test programs it made: stable IDs and logical executable lengths, with no build paths.
    pub programs: BTreeMap<String, u64>,
}

/// What made Cargo compile every package of one build again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Cause {
    /// Files of one package changed, and only it and the packages that use it were compiled.
    Edit {
        package: String,
        /// The workspace packages that use it, directly or through others.
        users: u32,
        /// A short hash of its files after the edit, the same in every checkout.
        content: String,
    },
    /// No file of the project changed, and these packages watch files of Git.
    Git {
        /// By package, the files that moved, such as `logs/HEAD`, or that are missing.
        watches: BTreeMap<String, Vec<String>>,
    },
}
