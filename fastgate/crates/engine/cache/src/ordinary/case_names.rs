//! The case names recorded in a graph result.

use serde::{Deserialize, Serialize};

/// The cases of one pass, by the IDs that a report shows.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CaseNames {
    pub passed: Vec<String>,
    /// The ones that the runner found and left out.
    pub skipped: Vec<String>,
}
