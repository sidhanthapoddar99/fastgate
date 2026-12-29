//! Test executables a build produced, independent of where their bytes landed.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rebuilt {
    /// Set only for a single changed file attributed to one workspace member.
    pub edited_package: Option<String>,
    /// Stable program IDs and logical executable lengths, with no build paths.
    pub programs: BTreeMap<String, u64>,
}
