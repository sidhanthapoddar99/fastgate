//! Finds the files `project.include` names, in the order they merge.
//!
//! Globs are globset's, with `/` as a literal separator, the same engine the rules use. Each glob
//! walks only the folder its literal prefix names. A symlinked folder is never entered, so a link
//! loop cannot trap the walk; each one skipped is a warning, so no part is dropped silently.
//! Relative includes stay under the project root. Absolute and home-prefixed includes name
//! their own external folder. A matched link may only resolve within that include's root.

mod observed;
mod walk;

use super::path;
use crate::config::de::Sourced;
use fastgate_diag::{Diagnostic, Severity, codes};
use globset::GlobMatcher;
pub use observed::IncludeGlobs;
pub(in crate::config) use observed::resolve;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::time::Instant;
use walk::Walk;

/// The globs of one search.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(in crate::config) struct Patterns {
    /// Those the project's `include` names. One that matches no file is a warning.
    pub named: Vec<Sourced<String>>,
    /// Those of the project's own folder, which a project need not have.
    pub folder: Vec<Sourced<String>>,
}

struct Resolved {
    files: Vec<PathBuf>,
    diags: Vec<Diagnostic>,
    walks: Vec<Walk>,
}

fn checked_folder(
    root: &Path,
    g: &Sourced<String>,
    optional: bool,
    mut result: Matches,
) -> fastgate_diag::Result<Matches> {
    if optional
        && g.value == super::folder::RESOURCES
        && let Some(walk) = &result.walk
    {
        let scripts = root.join(crate::config::keys::resource::SCRIPTS);
        result.paths.retain(|path| !path.starts_with(&scripts));
        if let Some(path) = walk.invalid_resource_entry(&scripts) {
            return Err(g
                .diagnostic(
                    &codes::config::BAD_INCLUDE,
                    format!(
                        "{}: resources must be regular .yaml files without links. Put ordinary helper files under .fastgate/resources/scripts/",
                        path.display()
                    ),
                )
                .boxed());
        }
        if !walk.verified() {
            return Err(g
                .diagnostic(
                    &codes::config::BAD_INCLUDE,
                    "cannot verify .fastgate/resources",
                )
                .boxed());
        }
    }
    Ok(result)
}

fn resolve_until(
    root: &Path,
    project_file: &Path,
    globs: &Patterns,
    home: Option<&Path>,
    deadline: Option<Instant>,
) -> Resolved {
    let (real_root, real_main) = match (real(root), real(project_file)) {
        (Ok(r), Ok(m)) => (r, m),
        (Err(e), _) | (_, Err(e)) => {
            return Resolved {
                files: Vec::new(),
                diags: vec![*e],
                walks: Vec::new(),
            };
        }
    };
    // Each match, with the glob that found it first.
    let mut found = BTreeMap::new();
    let mut walks = Vec::new();
    let (mut errors, mut warnings) = (Vec::new(), Vec::new());
    let named = globs.named.iter().map(|g| (g, false));
    for (g, optional) in named.chain(globs.folder.iter().map(|g| (g, true))) {
        match matches(root, &real_root, (g, optional), home, deadline)
            .and_then(|result| checked_folder(root, g, optional, result))
        {
            Ok(matched) => {
                if let Some(walk) = matched.walk {
                    walks.push(walk);
                }
                if !optional && matched.paths.is_empty() && matched.links.is_empty() {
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
    Resolved {
        files,
        diags: errors,
        walks,
    }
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
fn real(path: &Path) -> fastgate_diag::Result<PathBuf> {
    fastgate_base::path::canonical(path)
        .map_err(|e| Diagnostic::io(&codes::config::UNREADABLE, path, "resolved", &e).boxed())
}

struct Matches {
    paths: Vec<PathBuf>,
    links: Vec<PathBuf>,
    anchor: PathBuf,
    walk: Option<Walk>,
}

/// One include's paths. The fixed folder before its first wildcard bounds an external walk. The
/// file of an `optional` one with no wildcard is looked for in its folder, so it may be absent.
fn matches(
    root: &Path,
    real_root: &Path,
    (g, optional): (&Sourced<String>, bool),
    home: Option<&Path>,
    deadline: Option<Instant>,
) -> fastgate_diag::Result<Matches> {
    let bad = |why: String| Box::new(g.diagnostic(&codes::config::BAD_INCLUDE, why));
    walk::check_deadline(deadline).map_err(|why| bad(why.to_string()))?;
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
    let mut literal = parts.iter().take_while(|p| !path::is_glob(p)).count();
    // An optional root file is a literal lookup. Listing the entire checkout
    // would also invalidate the config on every unrelated root-level edit.
    if optional && g.value == super::FASTIGNORE {
        match fastgate_base::fs::inspect::regular(root, Path::new(super::FASTIGNORE)) {
            Ok(true) => {}
            Ok(false) => {
                return Ok(Matches {
                    anchor: real_root.to_owned(),
                    paths: Vec::new(),
                    links: Vec::new(),
                    walk: None,
                });
            }
            Err(e) => return Err(bad(format!("cannot read .fastignore: {e}"))),
        }
    } else if optional {
        literal = literal.min(parts.len() - 1);
    }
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
            walk: None,
        });
    }
    let base = glob_base(root, home, &g.value, &parts[..literal], &bad)?;
    match_glob(root, real_root, &base, &parts[literal..], &bad, deadline)
}

fn glob_base(
    root: &Path,
    home: Option<&Path>,
    value: &str,
    fixed: &[&str],
    bad: &impl Fn(String) -> Box<Diagnostic>,
) -> fastgate_diag::Result<PathBuf> {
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

fn anchor(root: &Path, real_root: &Path, folder: &Path) -> fastgate_diag::Result<PathBuf> {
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
    deadline: Option<Instant>,
) -> fastgate_diag::Result<Matches> {
    let matcher = matcher(parts, bad)?;
    let mut walk = Walk::default();
    let check_from = if base.starts_with(root) {
        root
    } else {
        Path::new("/")
    };
    if let Some(link) = linked_folder(check_from, base) {
        walk.links.push(link);
    } else {
        let depth = if parts.contains(&"**") {
            usize::MAX
        } else {
            parts.len()
        };
        walk.visit(base, depth, deadline)
            .map_err(|(path, e)| bad(format!("{} could not be read: {e}", path.display())))?;
    }
    walk.paths
        .retain(|p| p.strip_prefix(base).is_ok_and(|rel| matcher.is_match(rel)));
    walk.paths.sort_unstable();
    walk.links.sort_unstable();
    let anchor = if walk.paths.is_empty() {
        real_root.to_path_buf()
    } else {
        anchor(root, real_root, base)?
    };
    Ok(Matches {
        paths: walk.paths.clone(),
        links: walk.links.clone(),
        anchor,
        walk: Some(walk),
    })
}

/// An include or a folder glob, compiled once to say which paths it names.
#[derive(Debug, Clone)]
pub(in crate::config) enum Declared {
    /// The one path a declaration with no wildcard names.
    Path(PathBuf),
    /// The fixed folder before the first wildcard, and the glob of the rest below it.
    Glob { base: PathBuf, matcher: GlobMatcher },
}

/// Each declaration of a list compiled, or the error it gave, in the order written.
pub(in crate::config) type Declarations = Vec<fastgate_diag::Result<Declared>>;

/// Compiles `glob`, whose relative paths start at `root` and whose `~` is `home`.
pub(in crate::config) fn declared(
    root: &Path,
    home: Option<&Path>,
    glob: &Sourced<String>,
) -> fastgate_diag::Result<Declared> {
    let bad = |why: String| Box::new(glob.diagnostic(&codes::config::BAD_INCLUDE, why));
    let parts: Vec<_> = glob.value.split('/').collect();
    let literal = parts.iter().take_while(|part| !path::is_glob(part)).count();
    if literal == parts.len() {
        let named = path::expand(root, home, &glob.value).map_err(|why| bad(why.into()))?;
        return Ok(Declared::Path(named));
    }
    let base = glob_base(root, home, &glob.value, &parts[..literal], &bad)?;
    let matcher = matcher(&parts[literal..], &bad)?;
    Ok(Declared::Glob { base, matcher })
}

impl Declared {
    /// Whether `path`, already joined to the project root, is one this declaration names, even
    /// if it was deleted.
    pub(in crate::config) fn names(&self, path: &Path) -> bool {
        match self {
            Self::Path(named) => named.as_path() == path,
            Self::Glob { base, matcher } => path
                .strip_prefix(base)
                .is_ok_and(|rel| matcher.is_match(rel)),
        }
    }
}

/// Whether one of `declared` names `path`, already joined to the project root. The list is
/// walked in order, and one that did not compile answers with its error when the walk reaches
/// it, so a match before it still wins.
pub(in crate::config) fn any_names(
    declared: &[fastgate_diag::Result<Declared>],
    path: &Path,
) -> fastgate_diag::Result<bool> {
    for entry in declared {
        match entry {
            Ok(one) if one.names(path) => return Ok(true),
            Ok(_) => {}
            Err(error) => return Err(error.clone()),
        }
    }
    Ok(false)
}

fn matcher(
    parts: &[&str],
    bad: &impl Fn(String) -> Box<Diagnostic>,
) -> fastgate_diag::Result<GlobMatcher> {
    let pattern = parts.join("/");
    fastgate_base::glob::path(&pattern)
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
