//! Finds the files `project.include` names, in the order they merge.
//!
//! Globs are globset's, with `/` as a literal separator, the same engine the rules use. Each glob
//! walks only the folder its literal prefix names. A symlinked folder is never entered, so a link
//! loop cannot trap the walk; each one skipped is a warning, so no part is dropped silently.
//! Every match is resolved and must sit under the resolved project root, so no link reaches
//! outside it.

use crate::de::Sourced;
use fast_gate_diag::{Diagnostic, Severity, codes};
use globset::{GlobBuilder, GlobMatcher};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

/// The included files that can be read, absolute, sorted by their path under the root, and every
/// error and warning about the rest. An error fails the load, because a missing part changes
/// the config, but the parts that can be read are still checked.
pub fn resolve(
    root: &Path,
    project_file: &Path,
    globs: &[Sourced<String>],
) -> (Vec<PathBuf>, Vec<Diagnostic>) {
    let (real_root, real_main) = match (real(root), real(project_file)) {
        (Ok(r), Ok(m)) => (r, m),
        (Err(e), _) | (_, Err(e)) => return (Vec::new(), vec![*e]),
    };
    // Each match, with the glob that found it first.
    let mut found = BTreeMap::new();
    let (mut errors, mut warnings) = (Vec::new(), Vec::new());
    for g in globs {
        match matches(root, g) {
            Ok((paths, links)) => {
                // A skipped link already says why a glob may have matched nothing.
                if links.is_empty() {
                    found_or_warn(paths, g, &mut found, &mut warnings);
                } else {
                    warnings.extend(links.iter().map(|l| skipped_link(root, g, l)));
                    paths.into_iter().for_each(|p| {
                        found.entry(p).or_insert(g);
                    });
                }
            }
            Err(e) => errors.push(*e),
        }
    }
    // Every file sits under the root, so path order is the order of the paths under the root.
    // Two paths that resolve to one file are one part: the first in that order stays.
    let mut seen = BTreeSet::new();
    let mut files = Vec::new();
    for (path, g) in found {
        let resolved = match real(&path) {
            Ok(r) => r,
            Err(e) => {
                errors.push(*e);
                continue;
            }
        };
        let shown = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .display()
            .to_string();
        if !resolved.starts_with(&real_root) {
            let why = format!(
                "`{shown}` resolves outside the project root, to {}",
                resolved.display()
            );
            errors.push(g.diagnostic(&codes::config::BAD_INCLUDE, why));
        } else if resolved == real_main {
            let why = format!("`{shown}` is the project file itself");
            errors.push(g.diagnostic(&codes::config::BAD_INCLUDE, why));
        } else if resolved.is_file() && seen.insert(resolved) {
            files.push(path);
        }
    }
    errors.extend(warnings);
    (files, errors)
}

/// Adds a glob's matches, each with the first glob that found it, or warns that it found none.
fn found_or_warn<'g>(
    paths: Vec<PathBuf>,
    g: &'g Sourced<String>,
    found: &mut BTreeMap<PathBuf, &'g Sourced<String>>,
    warnings: &mut Vec<Diagnostic>,
) {
    if paths.is_empty() {
        let mut w = g.diagnostic(
            &codes::config::EMPTY_INCLUDE,
            format!("`{}` matches no file", g.value),
        );
        w.severity = Severity::Warning;
        warnings.push(w);
    }
    for p in paths {
        found.entry(p).or_insert(g);
    }
}

/// The warning for a symlinked folder a glob did not enter.
fn skipped_link(root: &Path, g: &Sourced<String>, link: &Path) -> Diagnostic {
    let shown = link.strip_prefix(root).unwrap_or(link).display();
    let mut w = g.diagnostic(
        &codes::config::SKIPPED_LINK,
        format!(
            "`{shown}` is a link to a folder, which `{}` does not enter",
            g.value
        ),
    );
    w.severity = Severity::Warning;
    w
}

/// A path with every link resolved.
fn real(path: &Path) -> fast_gate_diag::Result<PathBuf> {
    std::fs::canonicalize(path).map_err(|e| {
        Box::new(Diagnostic::error(
            &codes::config::UNREADABLE,
            format!("{} could not be resolved: {e}", path.display()),
        ))
    })
}

/// The files one glob matches, and the symlinked folders it did not enter. A glob with no
/// wildcard must match its file.
fn matches(
    root: &Path,
    g: &Sourced<String>,
) -> fast_gate_diag::Result<(Vec<PathBuf>, Vec<PathBuf>)> {
    let bad = |why: String| Box::new(g.diagnostic(&codes::config::BAD_INCLUDE, why));
    if let Some(why) = outside_root(&g.value) {
        return Err(bad(why));
    }
    let matcher = matcher(g)?;
    let parts: Vec<&str> = g.value.split('/').collect();
    let literal = parts.iter().take_while(|p| !is_glob(p)).count();
    if literal == parts.len() {
        let path = root.join(&g.value);
        return match std::fs::metadata(&path) {
            Ok(m) if m.is_file() => Ok((vec![path], Vec::new())),
            Ok(_) => Err(bad(format!("`{}` is not a file", g.value))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                Err(bad(format!("`{}` names no file", g.value)))
            }
            Err(e) => Err(bad(format!("`{}` could not be read: {e}", g.value))),
        };
    }
    if let Some(link) = linked_folder(root, &parts[..literal]) {
        return Ok((Vec::new(), vec![link]));
    }
    let base = root.join(parts[..literal].join("/"));
    let depth = if parts[literal..].contains(&"**") {
        usize::MAX
    } else {
        parts.len() - literal
    };
    let (mut out, mut links) = (Vec::new(), Vec::new());
    walk(&base, depth, &mut out, &mut links)
        .map_err(|(path, e)| bad(format!("{} could not be read: {e}", path.display())))?;
    out.retain(|p| p.strip_prefix(root).is_ok_and(|rel| matcher.is_match(rel)));
    Ok((out, links))
}

pub(crate) fn names_path(declared: &Sourced<String>, path: &Path) -> fast_gate_diag::Result<bool> {
    if !is_glob(&declared.value) {
        return Ok(Path::new(&declared.value) == path);
    }
    Ok(matcher(declared)?.is_match(path))
}

fn matcher(declared: &Sourced<String>) -> fast_gate_diag::Result<GlobMatcher> {
    GlobBuilder::new(&declared.value)
        .literal_separator(true)
        .build()
        .map(|glob| glob.compile_matcher())
        .map_err(|e| {
            Box::new(declared.diagnostic(
                &codes::config::BAD_INCLUDE,
                format!("`{}` is not a valid glob: {}", declared.value, e.kind()),
            ))
        })
}

/// The first of a glob's fixed folders that is a link to a folder. A glob enters no linked
/// folder, whether the link is a fixed part of it or one its walk meets.
fn linked_folder(root: &Path, fixed: &[&str]) -> Option<PathBuf> {
    let mut path = root.to_path_buf();
    for part in fixed {
        path.push(part);
        let is_link = std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_symlink());
        if is_link && path.is_dir() {
            return Some(path);
        }
    }
    None
}

fn is_glob(part: &str) -> bool {
    part.contains(['*', '?', '[', '{'])
}

/// Every file under `dir`, at most `depth` levels down. A missing base folder has no files; any
/// other failure to read is an error, because a part that cannot be read changes the config.
fn walk(
    dir: &Path,
    depth: usize,
    out: &mut Vec<PathBuf>,
    links: &mut Vec<PathBuf>,
) -> Result<(), (PathBuf, std::io::Error)> {
    if depth == 0 {
        return Ok(());
    }
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err((dir.to_path_buf(), e)),
    };
    for entry in entries {
        let entry = entry.map_err(|e| (dir.to_path_buf(), e))?;
        let path = entry.path();
        let kind = entry.file_type().map_err(|e| (path.clone(), e))?;
        if kind.is_dir() {
            walk(&path, depth - 1, out, links)?;
        } else if kind.is_symlink() && path.is_dir() {
            links.push(path);
        } else if kind.is_file() || kind.is_symlink() {
            // A link to a file, or to nothing, is matched like a file and resolved later.
            out.push(path);
        }
    }
    Ok(())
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
