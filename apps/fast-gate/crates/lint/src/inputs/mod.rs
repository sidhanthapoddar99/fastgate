//! What a unit's tool is given and what it reads: the unit's paths, each of which must hold a file,
//! turned into the words the tool takes; the files it checks, as the tool itself lists them where
//! it can; the config files it resolves; and a snapshot of all of them, taken before and after the
//! tool runs, so a file changed meanwhile is caught.
//!
//! Every file comes from the project's file list, the files git tracks or would add, and is on
//! disk: a name git still lists after its file was deleted is never handed to a tool.

mod chains;
pub mod configs;
pub mod snapshot;

use crate::tool::{Discovery, Tool};
use crate::unit::Unit;
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use std::path::Path;

/// A unit's paths, resolved against the project's files.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Paths {
    /// The words the tool is given, relative to the unit's root: each folder or file as written,
    /// each glob as the files it matches, or every file under the paths for a tool that is given
    /// files. A word that starts with `-` is written `./-…`, so no tool reads it as an option.
    pub given: Vec<String>,
    /// Every file under the paths, as project-root paths, sorted: what a snapshot covers.
    pub tree: Vec<String>,
}

/// The unit's paths against `project_files`, keeping only files on disk. `Err` names a path that
/// holds no file, or a glob that does not compile.
pub fn paths(unit: &Unit, root: &Path, project_files: &[String]) -> Result<Paths, String> {
    let present: Vec<&str> = project_files
        .iter()
        .filter(|f| unit.from_root(f).is_some())
        .filter(|f| std::fs::symlink_metadata(root.join(f)).is_ok())
        .map(String::as_str)
        .collect();
    if unit.tool.discovery() == Discovery::ProjectFile {
        return project_file(unit, &present);
    }
    let entries: Vec<String> = if unit.paths.is_empty() {
        vec![".".to_owned()]
    } else {
        unit.paths.clone()
    };
    let mut out = Paths::default();
    for entry in &entries {
        let matched = matches(unit, entry, &present)?;
        if matched.is_empty() {
            return Err(format!(
                "`{entry}` holds no file git lists under `{}`",
                shown(&unit.root)
            ));
        }
        let explicit = is_glob(entry) || unit.tool.discovery() == Discovery::GivenFiles;
        if explicit {
            out.given
                .extend(matched.iter().filter_map(|f| unit.from_root(f)).map(word));
        } else {
            out.given.push(word(entry.trim_end_matches('/')));
        }
        out.tree.extend(matched.into_iter().map(str::to_owned));
    }
    out.tree.sort();
    out.tree.dedup();
    out.given.dedup();
    Ok(out)
}

/// A tool that reads its own project file takes no path; what it may read is every file under its
/// folder.
fn project_file(unit: &Unit, present: &[&str]) -> Result<Paths, String> {
    if let Some(p) = unit.paths.first() {
        let tool = unit.tool.name();
        return Err(format!(
            "{tool} reads its own project file and takes no path, but `{p}` is given"
        ));
    }
    Ok(Paths {
        given: Vec::new(),
        tree: present.iter().map(|f| (*f).to_owned()).collect(),
    })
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

/// The project files one entry names: a glob's matches, or the files under a folder, or the file.
fn matches<'a>(unit: &Unit, entry: &str, present: &[&'a str]) -> Result<Vec<&'a str>, String> {
    if is_glob(entry) {
        let set = glob(entry)?;
        return Ok(present
            .iter()
            .copied()
            .filter(|f| unit.from_root(f).is_some_and(|r| set.is_match(r)))
            .collect());
    }
    let entry = entry.trim_end_matches('/');
    let whole = entry.is_empty() || entry == ".";
    Ok(present
        .iter()
        .copied()
        .filter(|f| unit.from_root(f).is_some_and(|r| whole || under(r, entry)))
        .collect())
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

/// The files a tool's own listing printed, as project-root paths, sorted: each line one path,
/// relative to the folder it ran in or absolute, inside the project.
pub fn listed(
    tool: Tool,
    stdout: &str,
    place: crate::finding::Place<'_>,
) -> Result<Vec<String>, String> {
    let mut files = Vec::new();
    for line in stdout.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let path = place.file(line);
        if path.starts_with('/') || path.starts_with("..") {
            let shown = crate::parse::excerpt(line);
            return Err(format!(
                "{} listed `{shown}`, which is outside the project",
                tool.name()
            ));
        }
        files.push(path);
    }
    files.sort();
    files.dedup();
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit(tool: Tool, root: &str, paths: &[&str]) -> Unit {
        Unit {
            name: "u".into(),
            tool,
            root: root.into(),
            paths: paths.iter().map(|p| (*p).to_owned()).collect(),
            launcher: vec!["x".into()],
            version: "1".into(),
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
    fn folders_stay_folders_globs_become_files_and_a_formatter_gets_every_file() {
        let (dir, files) = project(&["w/src/a.ts", "w/src/c.json", "w/tests/t.ts", "w2/x.ts"]);
        let p = paths(
            &unit(Tool::Oxlint, "w", &["src", "tests/*.ts"]),
            dir.path(),
            &files,
        )
        .expect("paths");
        assert_eq!(p.given, ["src", "tests/t.ts"]);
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
