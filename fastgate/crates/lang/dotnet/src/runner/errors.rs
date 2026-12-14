//! The errors a build prints: those of the compiler, of MSBuild and of NuGet.

use fastgate_diag::Location;
use fastgate_run::judge::tool_error::ToolError;
use std::path::Path;

/// The error in one line: `<file>(<line>,<column>): error <code>: <text> [<project>]`, where the
/// place may be missing. A test can print such a line too, but hardly with its project after it.
pub(super) fn error(root: &Path, line: &str) -> Option<ToolError> {
    let at = line.find(": error ")?;
    let (said, project) = match line.rsplit_once(" [") {
        Some((said, project)) if names_project(project) => (said, true),
        _ => (line, false),
    };
    let before = line[..at].trim();
    if !project && !before.ends_with("proj") && before != "MSBUILD" {
        return None;
    }
    let text = said.get(at + 2..)?.trim();
    let code = text.strip_prefix("error ")?.split(':').next()?;
    let digits = code.trim_start_matches(|c: char| c.is_ascii_alphabetic());
    if digits.is_empty() || !digits.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some(ToolError {
        text: text.to_owned(),
        place: place(root, before),
    })
}

/// A solution, a project, or a project with its framework, closed by the bracket.
fn names_project(at: &str) -> bool {
    at.ends_with(']') && (at.contains("proj") || at.contains(".sln"))
}

fn place(root: &Path, at: &str) -> Option<Location> {
    let shown = |file: &str| {
        let path = Path::new(file);
        let inside = path.strip_prefix(root).unwrap_or(path);
        Location::file(inside)
    };
    let Some((file, place)) = at.strip_suffix(')').and_then(|at| at.rsplit_once('(')) else {
        return at.ends_with("proj").then(|| shown(at));
    };
    let mut numbers = place.split(',').map(str::parse);
    let line = numbers.next()?.ok()?;
    Some(match numbers.next() {
        Some(Ok(column)) => shown(file).at(line, column),
        _ => Location {
            line: Some(line),
            ..shown(file)
        },
    })
}

#[cfg(test)]
mod tests;
