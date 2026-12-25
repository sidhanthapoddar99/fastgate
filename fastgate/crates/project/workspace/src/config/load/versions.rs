//! Which configs this fastgate reads: `min-version` names the release a config was written for, and a
//! release reads the configs written for itself and for releases back to [`OLDEST_CONFIG`].

/// The oldest `min-version` this release reads unchanged. A change that stops reading an old
/// layout or key raises it to the release that ships the change, so a config written for an
/// older release stops with one clear error and the way to convert it, not with an error per key.
pub const OLDEST_CONFIG: &str = SINCE;

/// The oldest `fastgate.toml` that `fastgate config migrate` reads. No check reads one.
pub const OLDEST_TOML: &str = "0.4.2";

use crate::config::form::SINCE;
use crate::config::tree::{Node, Value};
use fastgate_base::version::parse_semver;
use fastgate_diag::{Diagnostic, codes};

/// Checks `[general] min-version` against `current`, the running release, and against `oldest`,
/// before any other validation runs on the project's file. A config with no min-version, or one that
/// is not a version, passes here and is read key by key.
pub(super) fn check(
    tree: &Node,
    current: Option<&str>,
    oldest: Option<&str>,
) -> Option<Diagnostic> {
    let node = tree.at(&["general", "min-version"])?;
    let Value::String(written) = &node.value else {
        return None;
    };
    let wanted = parse_semver(written)?;
    let running = current.filter(|current| parse_semver(current).is_some());
    let diag = if running.is_some_and(|current| parse_semver(current) < Some(wanted)) {
        let current = running.unwrap_or_default();
        Diagnostic::error(
            &codes::config::MIN_VERSION,
            format!(
                "this project needs fastgate {written} or newer, and this is {current}; run the \
                 newer version"
            ),
        )
    } else if let Some(oldest) = oldest.filter(|oldest| Some(wanted) < parse_semver(oldest)) {
        let this = running.map_or_else(|| "this fastgate".to_owned(), |c| format!("fastgate {c}"));
        Diagnostic::error(
            &codes::config::OLD_CONFIG,
            format!(
                "this config was written for fastgate {written}; {this} reads configs from \
                 {oldest} on; run fastgate config migrate"
            ),
        )
    } else {
        return None;
    };
    Some(node.source.place(diag, "general.min-version"))
}

impl super::Loaded {
    /// The oldest config that this fastgate reads in the form of the project's own.
    pub fn reads_from(&self) -> &'static str {
        if self.file.extension().is_some_and(|kind| kind == "toml") {
            return OLDEST_TOML;
        }
        OLDEST_CONFIG
    }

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
