//! Validate each project source in a native file inventory.

use fastgate_diag::findings::finding::{Place, lexical, slashed};
use fastgate_workspace::check::Tool;
use std::collections::BTreeSet;
use std::path::{Component, Path};

pub fn listed(tool: Tool, stdout: &str, place: Place<'_>) -> Result<Vec<String>, String> {
    listed_matching(tool, stdout, place, |_| true)
}

pub(crate) fn listed_matching(
    tool: Tool,
    stdout: &str,
    place: Place<'_>,
    includes: impl Fn(&str) -> bool,
) -> Result<Vec<String>, String> {
    filtered(
        tool,
        stdout.lines().filter(|line| !line.is_empty()),
        place,
        includes,
    )
}

pub(crate) fn listed_records<'a>(
    tool: Tool,
    records: impl IntoIterator<Item = &'a str>,
    place: Place<'_>,
) -> Result<Vec<String>, String> {
    filtered(tool, records, place, |_| true)
}

fn filtered<'a>(
    tool: Tool,
    records: impl IntoIterator<Item = &'a str>,
    place: Place<'_>,
    includes: impl Fn(&str) -> bool,
) -> Result<Vec<String>, String> {
    let mut files = BTreeSet::new();
    for line in records {
        // Overlapping search roots can make the tool list a file twice. Validate each
        // spelling, but inspect the file and give it to the check only once.
        let wanted = |file: &str| !files.contains(file) && includes(file);
        if let Some(file) = one(tool, line, place, &wanted)? {
            files.insert(file);
        }
    }
    Ok(files.into_iter().collect())
}

fn one(
    tool: Tool,
    line: &str,
    place: Place<'_>,
    includes: &impl Fn(&str) -> bool,
) -> Result<Option<String>, String> {
    let joined = place.cwd.join(line);
    if line.len() > 4096
        || line.is_empty()
        || line.contains(['\r', '\n', '\0'])
        || joined.components().any(|p| p == Component::ParentDir)
    {
        return Err(format!("{} listed an invalid input path", tool.name()));
    }
    let relative = joined.strip_prefix(place.root);
    // Installed libraries and external dependencies never count as project coverage, for a tool
    // whose complete inventory is validated before this filtering step.
    if crate::tools::skips_dependencies(tool, relative.as_ref().ok().copied()) {
        return Ok(None);
    }
    let relative =
        relative.map_err(|_| format!("{} listed a path outside the project", tool.name()))?;
    let shown = slashed(relative);
    if !includes(&shown) {
        return Ok(None);
    }
    match fastgate_base::fs::inspect::metadata(place.root, relative) {
        Ok(Some(entry)) if entry.is_file() => Ok(Some(shown)),
        Ok(Some(entry)) if entry.is_symlink() && joined.is_file() => Ok(Some(shown)),
        Err(_) if joined.is_file() => Ok(Some(shown)),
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

/// Project diagnostic paths that the typechecker explicitly reported reading. Imported packages
/// outside the project may appear in the inventory, but cannot stand in for project findings.
pub(crate) fn diagnostic_paths(
    paths: &[String],
    findings: &[fastgate_diag::findings::Finding],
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
            if fastgate_base::fs::inspect::regular(place.root, Path::new(file)).ok() != Some(true) {
                return Err("a diagnostic names an unverified project file");
            }
            verified.push(file.clone());
        }
    }
    Ok(verified)
}
