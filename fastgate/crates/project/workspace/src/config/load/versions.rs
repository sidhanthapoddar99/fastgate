//! Which configs this fastgate reads: `min-version` names the release a config was written for, and a
//! release reads the configs written for itself and for releases back to [`OLDEST_CONFIG`].

use crate::config::form::SINCE;
use crate::config::tree::{Node, Value};
use fastgate_base::version::parse_semver;
use fastgate_diag::{Diagnostic, codes};

/// The oldest `min-version` this release reads unchanged.
pub const OLDEST_CONFIG: &str = SINCE;

/// Checks `min-version` against `current`, the running release, before any other validation runs on
/// the project's files. A config with no min-version, or one that is not a version, passes here and
/// is read key by key.
pub(super) fn check(tree: &Node, current: Option<&str>) -> Option<Diagnostic> {
    let node = tree.at(&["general", "min-version"])?;
    let Value::String(written) = &node.value else {
        return None;
    };
    let (wanted, current) = (parse_semver(written)?, current?);
    if parse_semver(current)? >= wanted {
        return None;
    }
    let why = format!(
        "this project needs fastgate {written} or newer, and this is {current}; run the newer \
         version"
    );
    let fault = Diagnostic::error(&codes::config::MIN_VERSION, why);
    Some(node.source.place(fault, "general.min-version"))
}

impl super::Loaded {
    /// The release the project file says it was written for, its `min-version`.
    pub fn written_for(&self) -> Option<&str> {
        let project = self
            .layers
            .iter()
            .find(|layer| layer.kind == super::LayerKind::Project)?;
        match &project.tree.at(&["general", "min-version"])?.value {
            Value::String(written) => Some(written),
            _ => None,
        }
    }
}
