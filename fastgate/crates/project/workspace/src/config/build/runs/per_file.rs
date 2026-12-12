//! The file-grained form of the command runner.

use super::RunKind;
use crate::config::build::values::{file_command_fault, file_matcher};
use crate::config::de::Sourced;
use crate::config::keys::target::{PerFileDef, TargetDef};
use fastgate_diag::{Diagnostic, codes};
use std::num::NonZeroU32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PerFile {
    pub files: Vec<String>,
    pub argv: Vec<String>,
    pub junit: bool,
    pub threads: Option<NonZeroU32>,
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
        threads: target.threads.as_ref().map(|threads| threads.value),
    };
    if let Err(why) = per_file.matcher() {
        faults.push(def.files.diagnostic(&codes::config::BAD_VALUE, why));
        return None;
    }
    Some(RunKind::PerFile(per_file))
}
