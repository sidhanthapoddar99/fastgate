//! What a unit's tool is given and what it reads: the unit's paths, each of which must hold a file,
//! turned into the words the tool takes; the files it checks, as the tool itself lists them where
//! it can; the config files it resolves; and a snapshot of all of them, taken before and after the
//! tool runs, so a file changed meanwhile is caught.
//!
//! Every file comes from the project's file list, the files git tracks or would add, and is on
//! disk: a name git still lists after its file was deleted is never handed to a tool.

pub(crate) mod baseline;
mod chains;
pub(crate) mod config_pins;
pub mod configs;
mod listed;
pub mod receipt;
mod recent;
pub(crate) mod rust;
pub mod snapshot;
pub(crate) mod verified;
pub mod writes;

use crate::tool::Discovery;
use crate::unit::Unit;
pub use baseline::typescript_source;
pub use configs::javascript_typecheck;
use fastgate_findings::input;
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
pub use listed::listed;
pub(crate) use listed::{diagnostic_paths, listed_matching, listed_records, tsc_inventory};
pub(crate) use recent::{Roots, nearest_package};
use std::collections::BTreeSet;
use std::path::{Component, Path};

/// A unit's paths, resolved against the project's files.
#[derive(Debug, Default)]
pub struct Paths {
    /// The words the tool is given, relative to the unit's root: each folder or file as written,
    /// each glob as the files it matches, or every file under the paths for a tool that is given
    /// files. A word that starts with `-` is written `./-…`, so no tool reads it as an option.
    pub given: Vec<String>,
    /// Every file under the paths, as project-root paths, sorted: what a snapshot covers.
    pub tree: Vec<String>,
    entries: Vec<Entry>,
}

#[derive(Debug)]
struct Entry {
    name: String,
    normalized: String,
    glob: Option<GlobSet>,
}

impl Entry {
    fn new(name: &str) -> Result<Self, String> {
        let normalized = normalize(name)?;
        let glob = is_glob(&normalized)
            .then(|| glob(&normalized))
            .transpose()?;
        Ok(Self {
            name: name.to_owned(),
            normalized,
            glob,
        })
    }

    fn matches(&self, unit: &Unit, project_path: &str) -> bool {
        unit.from_root(project_path).is_some_and(|path| {
            self.glob.as_ref().map_or_else(
                || self.normalized.is_empty() || under(path, &self.normalized),
                |glob| glob.is_match(path),
            )
        })
    }
}

impl Paths {
    /// Each path entry must contribute at least one file in the tool's listing.
    pub fn ensure_covered(&self, unit: &Unit, files: &[String]) -> Result<(), String> {
        for entry in &self.entries {
            if !files.iter().any(|p| entry.matches(unit, p)) {
                return Err(format!("`{}` holds no file the tool checks", entry.name));
            }
        }
        Ok(())
    }

    /// A native lister must walk before a glob can select from its eligible files.
    pub(crate) fn walks_for_globs(&self) -> bool {
        self.entries.iter().any(|entry| entry.glob.is_some())
    }

    /// Native discovery receives explicit operands and the fixed directory before each glob.
    pub(crate) fn listing_operands(&self) -> Vec<String> {
        let mut seen = BTreeSet::new();
        self.given
            .iter()
            .cloned()
            .chain(
                self.entries
                    .iter()
                    .filter(|entry| entry.glob.is_some())
                    .map(|entry| {
                        let prefix = entry
                            .normalized
                            .split('/')
                            .take_while(|part| !is_glob(part))
                            .collect::<Vec<_>>()
                            .join("/");
                        word(if prefix.is_empty() { "." } else { &prefix })
                    }),
            )
            .filter(|operand| seen.insert(operand.clone()))
            .collect()
    }

    /// The original path declarations in the formatter's own path syntax.
    pub(super) fn formatter_paths(&self) -> Vec<String> {
        self.entries
            .iter()
            .map(|entry| {
                if entry.normalized.is_empty() {
                    ".".to_owned()
                } else {
                    word(&entry.normalized)
                }
            })
            .collect()
    }

    /// Refuse a tool listing outside every supplied path.
    pub fn includes(&self, unit: &Unit, file: &str) -> bool {
        self.entries.is_empty() || self.entries.iter().any(|entry| entry.matches(unit, file))
    }
}

/// The paths relative to the project's root, with ordinary dot components removed.
pub fn normalize(path: &str) -> Result<String, String> {
    let mut parts = Vec::new();
    for part in Path::new(path).components() {
        match part {
            Component::CurDir => {}
            Component::Normal(name) => parts.push(name.to_string_lossy()),
            _ => {
                return Err(format!(
                    "`{path}` must be relative without parent components"
                ));
            }
        }
    }
    Ok(parts.join("/"))
}

/// Check the configured working directory before starting the tool.
pub fn working_dir(unit: &Unit, root: &Path) -> Result<(), String> {
    if unit.root.is_empty() {
        return Ok(());
    }
    match input::metadata(root, Path::new(&unit.root)) {
        Ok(Some(entry)) if entry.is_dir() => Ok(()),
        Ok(_) => Err(format!("`{}` is not a project directory", unit.root)),
        Err(e) => Err(format!("`{}` could not be inspected: {e}", unit.root)),
    }
}

fn present(root: &Path, path: &str) -> Result<bool, String> {
    if path.contains(['\n', '\r']) {
        return Err("a newline in a selected filename cannot be passed to this tool safely".into());
    }
    input::regular(root, Path::new(path)).map_err(|e| format!("`{path}`: {e}"))
}

/// The configured paths against the project's files. Native listers check the eligible set later.
pub fn paths(unit: &Unit, root: &Path, project_files: &[String]) -> Result<Paths, String> {
    let discovery = unit.tool.discovery();
    let entries = entries(unit, discovery)?;
    let mut out = Paths::default();
    for entry in &entries {
        let mut matched = Vec::new();
        for path in project_files.iter().filter(|p| entry.matches(unit, p)) {
            if present(root, path)? {
                matched.push(path.clone());
            }
        }
        let explicit = entry.glob.is_some() || discovery == Discovery::GivenFiles;
        if entry.glob.is_some() && matches!(discovery, Discovery::Lists(_)) {
            out.tree.extend(matched);
            continue;
        }
        supply(
            unit,
            discovery,
            root,
            entry,
            explicit,
            &matched,
            &mut out.given,
        )?;
        out.tree.extend(matched);
    }
    out.entries = if discovery == Discovery::ProjectFile {
        Vec::new()
    } else {
        entries
    };
    out.tree.sort();
    out.tree.dedup();
    let mut seen = std::collections::BTreeSet::new();
    out.given.retain(|p| seen.insert(p.clone()));
    Ok(out)
}

pub(crate) fn validate_paths(unit: &Unit) -> Result<(), String> {
    entries(unit, unit.tool.discovery()).map(drop)
}

/// Whether a path is inside the unit's declared operands before tool discovery.
pub fn within_operands(unit: &Unit, path: &str) -> Result<bool, String> {
    Ok(entries(unit, unit.tool.discovery())?
        .iter()
        .any(|entry| entry.matches(unit, path)))
}

fn entries(unit: &Unit, discovery: Discovery) -> Result<Vec<Entry>, String> {
    if discovery == Discovery::ProjectFile && !unit.paths.is_empty() {
        return Err(format!(
            "{} reads its own project file and takes no path",
            unit.tool.name()
        ));
    }
    if unit.paths.is_empty() {
        return Ok(vec![Entry::new(".")?]);
    }
    unit.paths.iter().map(|p| Entry::new(p)).collect()
}

fn supply(
    unit: &Unit,
    discovery: Discovery,
    root: &Path,
    entry: &Entry,
    explicit: bool,
    matched: &[String],
    out: &mut Vec<String>,
) -> Result<(), String> {
    if discovery == Discovery::ProjectFile {
        return Ok(());
    }
    if matched.is_empty() {
        let native = matches!(discovery, Discovery::Lists(_) | Discovery::Walks) && !explicit;
        if !native || !native_path(unit, root, &entry.normalized, discovery)? {
            return Err(format!(
                "`{}` holds no file under `{}`",
                entry.name,
                shown(&unit.root)
            ));
        }
    }
    if explicit {
        out.extend(matched.iter().filter_map(|f| unit.from_root(f)).map(word));
    } else {
        let path = if entry.normalized.is_empty() {
            "."
        } else {
            &entry.normalized
        };
        out.push(word(path));
    }
    Ok(())
}

fn native_path(unit: &Unit, root: &Path, path: &str, discovery: Discovery) -> Result<bool, String> {
    let full = unit.cwd(root).join(path);
    let relative = full
        .strip_prefix(root)
        .map_err(|_| "path escapes the project")?;
    if relative.as_os_str().is_empty() {
        return Ok(true);
    }
    match input::metadata(root, relative) {
        Ok(Some(entry)) if entry.is_dir() => Ok(true),
        Ok(Some(entry)) if entry.is_file() => Ok(discovery != Discovery::Walks),
        Ok(Some(_)) => Err(format!("`{path}` is a link or a special file")),
        Ok(None) => Ok(false),
        Err(e) => Err(format!("`{path}` could not be inspected: {e}")),
    }
}

fn shown(root: &str) -> &str {
    if root.is_empty() {
        "the project root"
    } else {
        root
    }
}

/// A path as a word no tool takes for an option.
pub fn word(path: &str) -> String {
    if path.starts_with('-') {
        format!("./{path}")
    } else {
        path.to_owned()
    }
}

pub fn is_glob(path: &str) -> bool {
    path.contains(['*', '?', '[', '{'])
}

fn under(path: &str, folder: &str) -> bool {
    path == folder
        || path
            .strip_prefix(folder)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// A glob matched with `/` as a separator: `*` stays in one folder.
fn glob(pattern: &str) -> Result<GlobSet, String> {
    let g = GlobBuilder::new(pattern)
        .literal_separator(true)
        .build()
        .map_err(|e| format!("`{pattern}` is not a valid glob: {e}"))?;
    GlobSetBuilder::new()
        .add(g)
        .build()
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool::Tool;

    fn unit(tool: Tool, root: &str, paths: &[&str]) -> Unit {
        Unit {
            name: "u".into(),
            tool,
            root: root.into(),
            paths: paths.iter().map(|p| (*p).to_owned()).collect(),
            launcher: vec![],
            executable: None,
            version: "1".into(),
            project_file: None,
            args: vec![],
        }
    }

    fn project(files: &[&str]) -> (tempfile::TempDir, Vec<String>) {
        let dir = tempfile::tempdir().expect("temp");
        for f in files {
            let p = dir.path().join(f);
            std::fs::create_dir_all(p.parent().expect("parent")).expect("mkdir");
            std::fs::write(p, "").expect("write");
        }
        (dir, files.iter().map(|f| (*f).to_owned()).collect())
    }

    #[test]
    fn native_discovery_resolves_globs_and_a_formatter_gets_every_git_candidate() {
        let (dir, files) = project(&["w/src/a.ts", "w/src/c.json", "w/tests/t.ts", "w2/x.ts"]);
        let p = paths(
            &unit(Tool::Oxlint, "w", &["src", "tests/*.ts"]),
            dir.path(),
            &files,
        )
        .expect("paths");
        assert_eq!(p.given, ["src"]);
        assert!(p.walks_for_globs());
        assert_eq!(p.tree, ["w/src/a.ts", "w/src/c.json", "w/tests/t.ts"]);
        let f = paths(&unit(Tool::Oxfmt, "w", &["src"]), dir.path(), &files).expect("formatter");
        assert_eq!(f.given, ["src/a.ts", "src/c.json"]);
    }

    #[test]
    fn a_gone_file_an_empty_path_and_a_bad_glob_are_told_apart() {
        let (dir, mut files) = project(&["w/a.py"]);
        files.push("w/gone/b.py".to_owned());
        let err = paths(&unit(Tool::Ruff, "w", &["gone"]), dir.path(), &files).expect_err("gone");
        assert!(err.contains("`gone`"), "{err}");
        assert!(paths(&unit(Tool::Ruff, "w", &["a/[b"]), dir.path(), &files).is_err());
        let whole = paths(&unit(Tool::Mypy, "w", &[]), dir.path(), &files).expect("whole");
        assert_eq!(whole.given, ["."]);
        assert!(paths(&unit(Tool::Tsc, "w", &["src"]), dir.path(), &files).is_err());
    }
}
