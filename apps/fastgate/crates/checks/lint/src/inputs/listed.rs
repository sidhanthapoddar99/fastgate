//! Validate each project source in a native file inventory.

use crate::finding::{Place, lexical, slashed};
use crate::tool::Tool;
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
        if let Some(file) = one(tool, line, place, &includes)?
            && !files.insert(file)
        {
            return Err(format!("{} listed an input more than once", tool.name()));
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
    // Installed libraries and external dependencies never count as project coverage.
    // TypeScript's complete inventory is validated before this filtering step.
    if tool == Tool::Tsc && relative.as_ref().map_or(true, |path| dependency(path)) {
        return Ok(None);
    }
    let relative =
        relative.map_err(|_| format!("{} listed a path outside the project", tool.name()))?;
    let shown = slashed(relative);
    if !includes(&shown) {
        return Ok(None);
    }
    match fastgate_diag::findings::input::metadata(place.root, relative) {
        Ok(Some(entry)) if entry.is_file() => Ok(Some(shown)),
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

/// Validate and normalize every native TypeScript entry, including installed libraries.
pub(crate) fn tsc_inventory<'a>(
    paths: impl IntoIterator<Item = &'a str>,
    place: Place<'_>,
) -> Result<Vec<String>, &'static str> {
    let mut files = BTreeSet::new();
    for path in paths {
        let absolute = Path::new(path);
        if !absolute.is_absolute()
            || path.len() > 4096
            || path.contains(['\r', '\0'])
            || absolute.components().any(|p| p == Component::ParentDir)
        {
            return Err("TypeScript listed an invalid inventory path");
        }
        let absolute = lexical(absolute);
        let source = absolute
            .strip_prefix(place.root)
            .ok()
            .filter(|p| !dependency(p));
        let regular = match source {
            Some(path) => {
                fastgate_diag::findings::input::regular(place.root, path).ok() == Some(true)
            }
            None => absolute.is_file(),
        };
        if !regular || !files.insert(absolute.to_string_lossy().into_owned()) {
            return Err("TypeScript listed an unverified or repeated inventory path");
        }
    }
    Ok(files.into_iter().collect())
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
            if fastgate_diag::findings::input::regular(place.root, Path::new(file)).ok()
                != Some(true)
            {
                return Err("a diagnostic names an unverified project file");
            }
            verified.push(file.clone());
        }
    }
    Ok(verified)
}
