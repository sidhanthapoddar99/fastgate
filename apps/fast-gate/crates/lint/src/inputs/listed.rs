//! Validate each project source in a native file inventory.

use crate::finding::{Place, slashed};
use crate::tool::Tool;
use std::collections::BTreeSet;
use std::path::{Component, Path};

pub fn listed(tool: Tool, stdout: &str, place: Place<'_>) -> Result<Vec<String>, String> {
    let mut files = BTreeSet::new();
    for line in stdout.lines().filter(|line| !line.is_empty()) {
        if let Some(file) = one(tool, line, place)? {
            if !files.insert(file) {
                return Err(format!("{} listed an input more than once", tool.name()));
            }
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
    // TypeScript reports installed libraries beside project sources. It takes neither group as
    // explicit operands. Libraries under dependency installations are excluded from source proof.
    if tool == Tool::Tsc && dependency(&joined) {
        return Ok(None);
    }
    let relative = joined
        .strip_prefix(place.root)
        .map_err(|_| format!("{} listed a path outside the project", tool.name()))?;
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
