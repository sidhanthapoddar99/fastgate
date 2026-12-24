//! The file-grained form of the command runner.

use super::RunKind;
use crate::config::build::values::{file_command_fault, file_matcher};
use crate::config::de::Sourced;
use crate::config::keys::target::{PerFileDef, TargetDef};
use fastgate_diag::{Diagnostic, codes};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PerFile {
    pub files: Vec<String>,
    pub argv: Vec<String>,
    pub junit: bool,
    /// Whether its files may run side by side.
    pub parallel: bool,
}

impl PerFile {
    /// Build the matcher for tracked labels relative to the checkout root.
    pub fn matcher(&self) -> Result<globset::GlobSet, String> {
        file_matcher(&self.files)
    }
}

pub(super) fn kind(
    target: &Sourced<TargetDef>,
    definition: &Sourced<PerFileDef>,
    faults: &mut Vec<Diagnostic>,
) -> Option<RunKind> {
    let def = &definition.value;
    if let Some(diagnostic) = file_command_fault(&def.command) {
        faults.push(diagnostic);
        return None;
    }
    let target = &target.value;
    let per_file = PerFile {
        files: def.files.value.clone(),
        argv: def.command.value.clone(),
        junit: target.junit.as_ref().is_some_and(|junit| junit.value),
        parallel: super::side_by_side(target),
    };
    if let Err(why) = per_file.matcher() {
        faults.push(def.files.diagnostic(&codes::config::BAD_VALUE, why));
        return None;
    }
    Some(RunKind::PerFile(per_file))
}
