//! Finds the files `project.include` names, in the order they merge.
//!
//! Globs are globset's, with `/` as a literal separator, the same engine the rules use. Each glob
//! walks only the folder its literal prefix names. A symlinked folder is never entered, so a link
//! loop cannot trap the walk; each one skipped is a warning, so no part is dropped silently.
//! Relative includes stay under the project root. Absolute and home-prefixed includes name
//! their own external folder. A matched link may only resolve within that include's root.

use super::path;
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
    home: Option<&Path>,
) -> (Vec<PathBuf>, Vec<Diagnostic>) {
    let (real_root, real_main) = match (real(root), real(project_file)) {
        (Ok(r), Ok(m)) => (r, m),
        (Err(e), _) | (_, Err(e)) => return (Vec::new(), vec![*e]),
    };
    // Each match, with the glob that found it first.
    let mut found = BTreeMap::new();
    let (mut errors, mut warnings) = (Vec::new(), Vec::new());
    for g in globs {
        match matches(root, &real_root, g, home) {
            Ok(matched) => {
                if matched.paths.is_empty() && matched.links.is_empty() {
                    empty_warning(g, &mut warnings);
                }
                warnings.extend(matched.links.iter().map(|link| skipped_link(root, g, link)));
                for path in matched.paths {
                    found
                        .entry(path)
                        .or_insert_with(|| (g, matched.anchor.clone()));
                }
            }
            Err(e) => errors.push(*e),
        }
    }
    // Two paths that resolve to one file are one part. Absolute path order is deterministic
    // for both project and external parts.
    let mut seen = BTreeSet::new();
    let mut files = Vec::new();
    for (path, (g, anchor)) in found {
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
        if !resolved.starts_with(&anchor) {
            let base = if anchor == real_root {
                "the project root"
            } else {
                "its external include folder"
            };
            let why = format!(
                "`{shown}` resolves outside {base}, to {}",
                resolved.display()
            );
            errors.push(g.diagnostic(&codes::config::BAD_INCLUDE, why));
        } else if resolved == real_main {
            let why = format!("`{shown}` is the project file itself");
            errors.push(g.diagnostic(&codes::config::BAD_INCLUDE, why));
        } else {
            match resolved.metadata() {
                Ok(meta) if meta.is_file() => {
                    if seen.insert(resolved) {
                        files.push(path);
                    }
                }
                Ok(_) => errors.push(g.diagnostic(
                    &codes::config::BAD_INCLUDE,
                    format!("`{shown}` is not a regular configuration file"),
                )),
                Err(error) => errors.push(g.diagnostic(
                    &codes::config::BAD_INCLUDE,
                    format!("`{shown}` could not be read: {error}"),
                )),
            }
        }
    }
    errors.extend(warnings);
    (files, errors)
}

fn empty_warning(g: &Sourced<String>, warnings: &mut Vec<Diagnostic>) {
    let mut warning = g.diagnostic(
        &codes::config::EMPTY_INCLUDE,
        format!("`{}` matches no file", g.value),
    );
    warning.severity = Severity::Warning;
    warnings.push(warning);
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

struct Matches {
    paths: Vec<PathBuf>,
    links: Vec<PathBuf>,
    anchor: PathBuf,
}

/// One include's paths. The fixed folder before its first wildcard bounds an external walk.
fn matches(
    root: &Path,
    real_root: &Path,
    g: &Sourced<String>,
    home: Option<&Path>,
) -> fast_gate_diag::Result<Matches> {
    let bad = |why: String| Box::new(g.diagnostic(&codes::config::BAD_INCLUDE, why));
    let expanded = path::expand(root, home, &g.value).map_err(|why| bad(why.into()))?;
    if Path::new(&g.value)
        .components()
        .any(|c| c == Component::ParentDir)
    {
        return Err(bad(
            "an include with a parent component needs an explicit absolute folder".into(),
        ));
    }
    let parts: Vec<_> = g.value.split('/').collect();
    let literal = parts.iter().take_while(|p| !path::is_glob(p)).count();
    if literal == parts.len() {
        match expanded.metadata() {
            Ok(metadata) if metadata.is_file() => {}
            Ok(_) => return Err(bad(format!("`{}` is not a file", g.value))),
            Err(error) => {
                return Err(bad(format!("`{}` could not be read: {error}", g.value)));
            }
        }
        let parent = expanded.parent().unwrap_or(root);
        return Ok(Matches {
            anchor: anchor(root, real_root, parent)?,
            paths: vec![expanded],
            links: Vec::new(),
        });
    }
    let base = glob_base(root, home, &g.value, &parts[..literal], &bad)?;
    match_glob(root, real_root, &base, &parts[literal..], &bad)
}

fn glob_base(
    root: &Path,
    home: Option<&Path>,
    value: &str,
    fixed: &[&str],
    bad: &impl Fn(String) -> Box<Diagnostic>,
) -> fast_gate_diag::Result<PathBuf> {
    let prefix = fixed.join("/");
    let base = if prefix.is_empty() {
        if value.starts_with('/') {
            PathBuf::from("/")
        } else {
            root.to_path_buf()
        }
    } else {
        path::expand(root, home, &prefix).map_err(|why| bad(why.into()))?
    };
    if base == Path::new("/") {
        return Err(bad(
            "an external include glob needs a fixed folder below /".into()
        ));
    }
    Ok(base)
}

fn anchor(root: &Path, real_root: &Path, folder: &Path) -> fast_gate_diag::Result<PathBuf> {
    if folder.starts_with(root) {
        Ok(real_root.to_path_buf())
    } else {
        real(folder)
    }
}

fn match_glob(
    root: &Path,
    real_root: &Path,
    base: &Path,
    parts: &[&str],
    bad: &impl Fn(String) -> Box<Diagnostic>,
) -> fast_gate_diag::Result<Matches> {
    let matcher = matcher(parts, bad)?;
    let mut paths = Vec::new();
    let mut links = Vec::new();
    let check_from = if base.starts_with(root) {
        root
    } else {
        Path::new("/")
    };
    if let Some(link) = linked_folder(check_from, base) {
        links.push(link);
    } else {
        let depth = if parts.contains(&"**") {
            usize::MAX
        } else {
            parts.len()
        };
        walk(base, depth, &mut paths, &mut links)
            .map_err(|(path, e)| bad(format!("{} could not be read: {e}", path.display())))?;
    }
    paths.retain(|p| p.strip_prefix(base).is_ok_and(|rel| matcher.is_match(rel)));
    let anchor = if paths.is_empty() {
        real_root.to_path_buf()
    } else {
        anchor(root, real_root, base)?
    };
    Ok(Matches {
        paths,
        links,
        anchor,
    })
}

pub(crate) fn names_path(
    root: &Path,
    home: Option<&Path>,
    declared: &Sourced<String>,
    path: &Path,
) -> fast_gate_diag::Result<bool> {
    let bad = |why: String| Box::new(declared.diagnostic(&codes::config::BAD_INCLUDE, why));
    let parts: Vec<_> = declared.value.split('/').collect();
    let literal = parts.iter().take_while(|part| !path::is_glob(part)).count();
    let path = root.join(path);
    if literal == parts.len() {
        return Ok(
            path::expand(root, home, &declared.value).map_err(|why| bad(why.into()))? == path,
        );
    }
    let base = glob_base(root, home, &declared.value, &parts[..literal], &bad)?;
    let pattern = matcher(&parts[literal..], &bad)?;
    Ok(path
        .strip_prefix(base)
        .is_ok_and(|rel| pattern.is_match(rel)))
}

fn matcher(
    parts: &[&str],
    bad: &impl Fn(String) -> Box<Diagnostic>,
) -> fast_gate_diag::Result<GlobMatcher> {
    let pattern = parts.join("/");
    GlobBuilder::new(&pattern)
        .literal_separator(true)
        .build()
        .map(|glob| glob.compile_matcher())
        .map_err(|e| bad(format!("`{pattern}` is not a valid glob: {}", e.kind())))
}

/// The first of a glob's fixed folders that is a link to a folder. A glob enters no linked
/// folder, whether the link is a fixed part of it or one its walk meets.
fn linked_folder(root: &Path, fixed: &Path) -> Option<PathBuf> {
    let mut path = root.to_path_buf();
    for part in fixed.strip_prefix(root).ok()?.components() {
        path.push(part.as_os_str());
        let is_link = std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_symlink());
        if is_link && path.is_dir() {
            return Some(path);
        }
    }
    None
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
        } else {
            // Match each leaf before validating its file type or resolving its link.
            out.push(path);
        }
    }
    Ok(())
}
