//! Finds the files `project.include` names, in the order they merge.

use crate::de::Sourced;
use fast_gate_diag::{Diagnostic, Severity, codes};
use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

/// The included files, absolute, sorted by their path under the root, with warnings for globs
/// that match nothing. Any error stops the load, because a missing part changes the config.
pub fn resolve(
    root: &Path,
    project_file: &Path,
    globs: &[Sourced<String>],
) -> Result<(Vec<PathBuf>, Vec<Diagnostic>), Vec<Diagnostic>> {
    // Every file sits under the root, so path order is the order of the paths under the root.
    let mut files = BTreeSet::new();
    let (mut errors, mut warnings) = (Vec::new(), Vec::new());
    for g in globs {
        match matches(root, project_file, g) {
            Ok(found) if found.is_empty() => {
                let mut w = g.diagnostic(
                    &codes::config::EMPTY_INCLUDE,
                    format!("`{}` matches no file", g.value),
                );
                w.severity = Severity::Warning;
                warnings.push(w);
            }
            Ok(found) => files.extend(found),
            Err(e) => errors.push(e),
        }
    }
    if !errors.is_empty() {
        errors.extend(warnings);
        return Err(errors);
    }
    Ok((files.into_iter().collect(), warnings))
}

/// The files one glob matches. A glob with no wildcard must match its file.
fn matches(
    root: &Path,
    project_file: &Path,
    g: &Sourced<String>,
) -> Result<Vec<PathBuf>, Diagnostic> {
    let bad = |why: String| g.diagnostic(&codes::config::BAD_INCLUDE, why);
    if let Some(why) = outside_root(&g.value) {
        return Err(bad(why));
    }
    let options = glob::MatchOptions {
        case_sensitive: true,
        require_literal_separator: true,
        require_literal_leading_dot: false,
    };
    let pattern = format!(
        "{}/{}",
        glob::Pattern::escape(&root.to_string_lossy()),
        g.value
    );
    let found: Vec<PathBuf> = glob::glob_with(&pattern, options)
        .map_err(|e| bad(format!("`{}` is not a valid glob: {}", g.value, e.msg)))?
        .filter_map(Result::ok)
        .filter(|p| p.is_file())
        .collect();
    if found.iter().any(|p| p == project_file) {
        return Err(bad(format!(
            "`{}` matches the project file itself",
            g.value
        )));
    }
    if found.is_empty() && !g.value.contains(['*', '?', '[']) {
        return Err(bad(format!("`{}` names no file", g.value)));
    }
    Ok(found)
}

/// Why a glob could reach outside the root, if it could.
fn outside_root(glob: &str) -> Option<String> {
    let path = Path::new(glob);
    if path.is_absolute() {
        return Some(format!(
            "`{glob}` is absolute; includes are relative to the project root"
        ));
    }
    path.components()
        .any(|c| matches!(c, Component::ParentDir))
        .then(|| format!("`{glob}` leaves the project root"))
}
