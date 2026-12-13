//! .NET's own keys.

use super::{Rules, SuiteTool, resolved, word};
use crate::config::build::paths::Paths;
use crate::config::keys::target::TargetDef;
use fastgate_diag::Diagnostic;

pub(super) const RULES: Rules = Rules {
    keys: &["cwd", "args", "project-file", "profile"],
    owned: &[],
};

pub(super) fn tool(
    def: &TargetDef,
    paths: &Paths<'_>,
    faults: &mut Vec<Diagnostic>,
) -> Option<SuiteTool> {
    let project = match &def.project_file {
        Some(key) => Some(resolved(
            key,
            paths.runner_path(key, def.cwd.is_some()),
            faults,
        )?),
        None => None,
    };
    Some(SuiteTool::Dotnet {
        project,
        configuration: (def.profile.as_ref()).map(|key| word(key, "a configuration", faults)),
    })
}
