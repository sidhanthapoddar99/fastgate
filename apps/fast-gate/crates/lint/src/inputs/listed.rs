//! Validate each project source in a native file inventory.

use crate::finding::{Place, lexical, slashed};
use crate::tool::Tool;
use std::collections::BTreeSet;
use std::path::{Component, Path};

pub fn listed(tool: Tool, stdout: &str, place: Place<'_>) -> Result<Vec<String>, String> {
    let mut files = BTreeSet::new();
    for line in stdout.lines().filter(|line| !line.is_empty()) {
        if let Some(file) = one(tool, line, place)?
            && !files.insert(file)
        {
            return Err(format!("{} listed an input more than once", tool.name()));
        }
    }
    Ok(files.into_iter().collect())
}

fn one(tool: Tool, line: &str, place: Place<'_>) -> Result<Option<String>, String> {
    let joined = place.cwd.join(line);
    if line.len() > 4096
        || line.contains('\r')
        || joined.components().any(|p| p == Component::ParentDir)
    {
        return Err(format!("{} listed an invalid input path", tool.name()));
    }
    let relative = joined.strip_prefix(place.root);
    // Installed libraries are not project source coverage. An ancestor of the project may
    // itself be named node_modules without making the whole project an installed library.
    if tool == Tool::Tsc
        && relative
            .as_ref()
            .map_or_else(|_| dependency(&joined), |path| dependency(path))
    {
        return Ok(None);
    }
    let relative =
        relative.map_err(|_| format!("{} listed a path outside the project", tool.name()))?;
    match fast_gate_findings::input::metadata(place.root, relative) {
        Ok(Some(entry)) if entry.is_file() => Ok(Some(slashed(relative))),
        Ok(Some(_)) => Err(format!("`{}` is not a regular file", slashed(relative))),
        Err(e) if e.kind() == std::io::ErrorKind::Other => {
            Err(format!("`{}`: {e}", slashed(relative)))
        }
        _ => Err(format!(
            "{} listed an input whose metadata could not be verified",
            tool.name()
        )),
    }
}

fn dependency(path: &Path) -> bool {
    path.components().any(|c| c.as_os_str() == "node_modules")
}

/// Project diagnostic paths that the typechecker explicitly reported reading. Imported packages
/// outside the project may appear in the inventory, but cannot stand in for project findings.
pub(crate) fn diagnostic_paths(
    paths: &[String],
    findings: &[crate::Finding],
    place: Place<'_>,
) -> Result<Vec<String>, &'static str> {
    let candidates: BTreeSet<_> = paths
        .iter()
        .filter_map(|path| {
            let absolute = lexical(&place.cwd.join(path));
            absolute.strip_prefix(place.root).ok().map(slashed)
        })
        .collect();
    let mut verified = Vec::new();
    for file in findings.iter().filter_map(|finding| finding.file.as_ref()) {
        if candidates.contains(file) {
            if fast_gate_findings::input::regular(place.root, Path::new(file)).ok() != Some(true) {
                return Err("a diagnostic names an unverified project file");
            }
            verified.push(file.clone());
        }
    }
    Ok(verified)
}
