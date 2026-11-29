//! Finds the files `project.include` names, in the order they merge.

use crate::de::Sourced;
use fast_gate_diag::{Diagnostic, codes};
use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

/// The included files, absolute, sorted by their path under the root, with warnings for globs
/// that match nothing. Any error stops the load, because a missing part changes the config.
pub fn resolve(
    root: &Path,
    project_file: &Path,
    globs: &[Sourced<String>],
) -> Result<(Vec<PathBuf>, Vec<Diagnostic>), Vec<Diagnostic>> {
    let mut files = BTreeSet::new();
    let (mut errors, mut warnings) = (Vec::new(), Vec::new());
    let options = glob::MatchOptions {
        case_sensitive: true,
        require_literal_separator: true,
        require_literal_leading_dot: false,
    };
    for g in globs {
        if let Some(why) = outside_root(&g.value) {
            errors.push(g.diagnostic(&codes::config::BAD_INCLUDE, why));
            continue;
        }
        let pattern = format!(
            "{}/{}",
            glob::Pattern::escape(&root.to_string_lossy()),
            g.value
        );
        let matched = match glob::glob_with(&pattern, options) {
            Ok(paths) => paths
                .filter_map(Result::ok)
                .filter(|p| p.is_file())
                .collect::<Vec<_>>(),
            Err(e) => {
                errors.push(g.diagnostic(
                    &codes::config::BAD_INCLUDE,
                    format!("`{}` is not a valid glob: {}", g.value, e.msg),
                ));
                continue;
            }
        };
        if matched.iter().any(|p| p == project_file) {
            errors.push(g.diagnostic(
                &codes::config::BAD_INCLUDE,
                format!("`{}` matches the project file itself", g.value),
            ));
            continue;
        }
        if matched.is_empty() {
            let literal = !g.value.contains(['*', '?', '[']);
            if literal {
                errors.push(g.diagnostic(
                    &codes::config::BAD_INCLUDE,
                    format!("`{}` names no file", g.value),
                ));
            } else {
                let mut w = g.diagnostic(
                    &codes::config::EMPTY_INCLUDE,
                    format!("`{}` matches no file", g.value),
                );
                w.severity = fast_gate_diag::Severity::Warning;
                warnings.push(w);
            }
        }
        files.extend(matched);
    }
    if !errors.is_empty() {
        errors.extend(warnings);
        return Err(errors);
    }
    // Sorted by the path under the root, which is the order they merge in.
    let mut files: Vec<_> = files.into_iter().collect();
    files.sort_by(|a, b| a.strip_prefix(root).ok().cmp(&b.strip_prefix(root).ok()));
    Ok((files, warnings))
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
