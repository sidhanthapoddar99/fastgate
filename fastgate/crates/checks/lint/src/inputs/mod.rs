//! What a unit's tool is given and what it reads: the unit's paths, each of which must hold a file,
//! turned into the words the tool takes; the files it checks, as the tool itself lists them where
//! it can; the config files it resolves; and a snapshot of all of them, taken before and after the
//! tool runs, so a file changed meanwhile is caught.
//!
//! Every file comes from the project's file list, the files git tracks or would add, and is on
//! disk: a name git still lists after its file was deleted is never handed to a tool.

pub(crate) mod baseline;
pub(crate) mod config_pins;
pub mod configs;
mod follow;
mod listed;
pub mod receipt;
mod recent;
pub mod snapshot;
pub mod verified;

use fastgate_base::fs::inspect;
use fastgate_workspace::check::Discovery;
use fastgate_workspace::check::Unit;
use fastgate_workspace::check::paths::{Entry, entries, is_glob, word};
pub use listed::listed;
pub(crate) use listed::{diagnostic_paths, listed_matching, listed_records};
pub(crate) use recent::{Roots, nearest_package};
use snapshot::MetadataReader;
use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::sync::Mutex;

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
    links: BTreeSet<String>,
    pub(crate) folders: BTreeSet<String>,
}

impl Paths {
    /// Native inventories decide which links are read. A formatter needs file names and
    /// must never receive a folder as a file operand.
    fn candidate(
        &mut self,
        root: &Path,
        discovery: Discovery,
        path: &str,
        found: Found,
    ) -> Result<bool, String> {
        if found == Found::Link && discovery == Discovery::ProjectFile {
            return Ok(false);
        }
        if path.contains(['\n', '\r']) {
            return Err(
                "a newline in a selected filename cannot be passed to this tool safely".into(),
            );
        }
        match found {
            Found::Nothing => Ok(false),
            Found::File => Ok(true),
            Found::Other => Err(format!("`{path}`: expected a regular file")),
            Found::Link => match root.join(path).metadata() {
                Ok(meta) if meta.is_file() => {
                    self.links.insert(path.to_owned());
                    Ok(true)
                }
                Ok(meta) if meta.is_dir() => {
                    self.folders.insert(path.to_owned());
                    Ok(false)
                }
                Ok(_) => Err(format!("`{path}` links to a special file")),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
                Err(err) => Err(format!("`{path}`: {err}")),
            },
        }
    }

    pub(crate) fn link_receipt(&self, root: &Path) -> Result<Option<receipt::FileReceipt>, String> {
        if self.links.is_empty() {
            return Ok(None);
        }
        let names = self.links.iter().map(|path| root.join(path));
        let names: Vec<_> = names.map(|path| path.display().to_string()).collect();
        receipt::FileReceipt::take(names.iter().map(String::as_str))
            .map(Some)
            .map_err(|why| why.to_string())
    }

    /// A native walk can report a file below a folder link that Git lists as one entry.
    pub(crate) fn through_folder(&self, file: &str) -> bool {
        !self.folders.is_empty()
            && Path::new(file)
                .ancestors()
                .skip(1)
                .any(|dir| dir.to_str().is_some_and(|dir| self.folders.contains(dir)))
    }

    /// Each path entry must contribute at least one file in the tool's listing.
    pub fn ensure_covered(&self, unit: &Unit, files: &[String]) -> Result<(), String> {
        for entry in &self.entries {
            if !files.iter().any(|p| entry.matches(unit, p)) {
                return Err(format!("`{}` holds no file the tool checks", entry.name()));
            }
        }
        Ok(())
    }

    /// A native lister must walk before a glob can select from its eligible files.
    pub(crate) fn walks_for_globs(&self) -> bool {
        self.entries.iter().any(Entry::is_glob)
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
                    .filter(|entry| entry.is_glob())
                    .map(|entry| {
                        let prefix = entry
                            .normalized()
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
                if entry.normalized().is_empty() {
                    ".".to_owned()
                } else {
                    word(entry.normalized())
                }
            })
            .collect()
    }

    /// Refuse a tool listing outside every supplied path.
    pub fn includes(&self, unit: &Unit, file: &str) -> bool {
        self.entries.is_empty() || self.entries.iter().any(|entry| entry.matches(unit, file))
    }
}

/// Check the configured working directory before starting the tool.
pub fn working_dir(unit: &Unit, root: &Path) -> Result<(), String> {
    if unit.root.is_empty() {
        return Ok(());
    }
    match inspect::metadata(root, Path::new(&unit.root)) {
        Ok(Some(entry)) if entry.is_dir() => Ok(()),
        Ok(_) => Err(format!("`{}` is not a project directory", unit.root)),
        Err(e) => Err(format!("`{}` could not be inspected: {e}", unit.root)),
    }
}

/// What stands at a project file's name.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Found {
    Nothing,
    File,
    Link,
    Other,
}

/// What one look saw of each project file it asked about, so the units of that look, which share
/// most of their files, ask the file system once per file and agree on what they saw, also when
/// they look on several threads: the first answer kept is the one every unit takes.
#[derive(Default)]
pub struct Seen(Mutex<HashMap<String, Found>>);

impl Seen {
    fn at(&self, reader: &MetadataReader<'_>, path: &str) -> Result<Found, String> {
        if let Some(&found) = fastgate_base::sync::lock(&self.0).get(path) {
            return Ok(found);
        }
        let entry = reader.read(Path::new(path));
        let found = match entry.map_err(|e| format!("`{path}`: {e}"))? {
            None => Found::Nothing,
            Some(entry) if entry.is_file() => Found::File,
            Some(entry) if entry.is_symlink() => Found::Link,
            Some(_) => Found::Other,
        };
        Ok(*fastgate_base::sync::lock(&self.0)
            .entry(path.to_owned())
            .or_insert(found))
    }
}

/// The configured paths against the project's files. Native listers check the eligible set later.
pub fn paths(unit: &Unit, root: &Path, project_files: &[String]) -> Result<Paths, String> {
    paths_seen(unit, root, project_files, &Seen::default())
}

/// [`paths`] within a look whose answers about each file `seen` keeps.
pub fn paths_seen(
    unit: &Unit,
    root: &Path,
    project_files: &[String],
    seen: &Seen,
) -> Result<Paths, String> {
    let discovery = unit.tool.discovery();
    let entries = entries(unit)?;
    let reader = MetadataReader::open(root)?;
    let mut out = Paths::default();
    for entry in &entries {
        let mut matched = Vec::new();
        for path in project_files.iter().filter(|p| entry.matches(unit, p)) {
            if out.candidate(root, discovery, path, seen.at(&reader, path)?)? {
                matched.push(path.clone());
            }
        }
        let explicit = entry.is_glob() || discovery == Discovery::GivenFiles;
        if entry.is_glob() && matches!(discovery, Discovery::Lists(_)) {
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
    reader.verify()?;
    out.entries = if discovery == Discovery::ProjectFile {
        Vec::new()
    } else {
        entries
    };
    out.tree.sort();
    out.tree.dedup();
    let mut given = BTreeSet::new();
    out.given.retain(|p| given.insert(p.clone()));
    Ok(out)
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
    let given: Vec<&String> = if explicit && discovery == Discovery::Walks {
        matched
            .iter()
            .filter(|f| crate::tools::walk_source(discovery, Path::new(f.as_str())))
            .collect()
    } else {
        matched.iter().collect()
    };
    if given.is_empty() {
        let native = matches!(discovery, Discovery::Lists(_) | Discovery::Walks) && !explicit;
        if !native || !native_path(unit, root, entry.normalized(), discovery)? {
            return Err(format!(
                "`{}` holds no file under `{}`",
                entry.name(),
                shown(&unit.root)
            ));
        }
    }
    if explicit {
        out.extend(
            given
                .into_iter()
                .filter_map(|f| unit.from_root(f))
                .map(word),
        );
    } else {
        let path = if entry.normalized().is_empty() {
            "."
        } else {
            entry.normalized()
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
    match inspect::metadata(root, relative) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_workspace::check::Tool;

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
            clippy: Default::default(),
            incremental: false,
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
    fn overlapping_globs_count_each_listed_file_once() {
        use fastgate_diag::findings::finding::Place;

        let (dir, files) = project(&["src/a.ts", "src/sub/b.ts"]);
        let place = Place {
            root: dir.path(),
            cwd: dir.path(),
        };
        for tool in [Tool::Oxlint, Tool::Ruff] {
            let unit = unit(tool, "", &["src/**/*.ts", "src/sub/*.ts"]);
            let paths = paths(&unit, dir.path(), &files).unwrap();
            let lines = "src/sub/b.ts\nsrc/a.ts\nsrc/sub/b.ts\n";
            let got = listed_matching(tool, lines, place, |file| paths.includes(&unit, file));
            let got = got.unwrap();
            paths.ensure_covered(&unit, &got).unwrap();
            assert_eq!(got, files);
            assert!(listed(tool, "src/a.ts\nsrc/a.ts\n../bad", place).is_err());
        }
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

    /// A formatter takes file links. Git never gives us children of a linked directory.
    #[cfg(unix)]
    #[test]
    fn a_file_link_is_an_operand_only_for_a_tool_that_takes_files() {
        use std::os::unix::fs::symlink;
        let (dir, mut files) = project(&["w/src/a.ts", "w/tsconfig.json"]);
        symlink("a.ts", dir.path().join("w/src/b.ts")).expect("link");
        symlink("src", dir.path().join("w/more")).expect("linked folder");
        files.push("w/src/b.ts".to_owned());
        let lists = unit(Tool::Tsc, "w", &[]);
        let listed = paths(&lists, dir.path(), &files).expect("a linked file");
        assert_eq!(listed.tree, ["w/src/a.ts", "w/tsconfig.json"]);
        let given = unit(Tool::Oxfmt, "w", &["src"]);
        let given = paths(&given, dir.path(), &files).unwrap();
        assert_eq!(given.given, ["src/a.ts", "src/b.ts"]);
        assert!(given.links.contains("w/src/b.ts"));

        files.pop();
        files.push("w/more/a.ts".to_owned());
        let why = paths(&lists, dir.path(), &files).expect_err("a linked folder");
        assert!(why.contains("an ancestor is a link"), "{why}");
        files.pop();
        // Git lists a repo inside this one as one name, and that name is a folder.
        files.push("w/src".to_owned());
        assert!(paths(&lists, dir.path(), &files).is_err(), "a folder");
        files.pop();
        files.extend(["w/src/gone.ts", "w/src/two\nlines.ts"].map(str::to_owned));
        let why = paths(&lists, dir.path(), &files).expect_err("a newline");
        assert!(why.contains("a newline"), "{why}");
    }

    #[test]
    fn units_of_one_look_share_what_it_saw_of_each_file() {
        let (dir, files) = project(&["w/src/a.ts", "w/src/b.ts"]);
        let formatter = unit(Tool::Oxfmt, "w", &["src"]);
        let seen = Seen::default();
        let first = paths_seen(&formatter, dir.path(), &files, &seen).expect("first");
        assert_eq!(first.given, ["src/a.ts", "src/b.ts"]);
        std::fs::remove_file(dir.path().join("w/src/b.ts")).expect("remove");
        let same = paths_seen(&formatter, dir.path(), &files, &seen).expect("same look");
        assert_eq!(same.given, first.given);
        let next = paths(&formatter, dir.path(), &files).expect("next look");
        assert_eq!(next.given, ["src/a.ts"]);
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

    #[test]
    fn walking_typecheck_with_except_passes_only_language_sources() {
        let (dir, files) = project(&[
            "README.md",
            "pyproject.toml",
            "uv.lock",
            "app/main.py",
            "app/types.pyi",
            "scripts/gen.py",
        ]);
        for tool in [Tool::Mypy, Tool::Ty] {
            let found = paths(&unit(tool, "", &[".", "!scripts"]), dir.path(), &files)
                .expect("python sources");
            assert_eq!(found.given, ["app/main.py", "app/types.pyi"], "{tool:?}");
            let empty = paths(
                &unit(tool, "", &[".", "!app", "!scripts"]),
                dir.path(),
                &files,
            );
            assert!(
                empty.is_err(),
                "{tool:?} must refuse when only non-Python files remain"
            );
        }
        // Listing tools keep `given` empty when `!` turns an entry into a glob, so they never
        // hand non-language files directly on argv.
        for tool in [Tool::Ruff, Tool::Oxlint] {
            let found = paths(&unit(tool, "", &[".", "!scripts"]), dir.path(), &files)
                .expect("listing tool");
            assert!(found.given.is_empty(), "{tool:?}: {:?}", found.given);
            assert!(found.walks_for_globs(), "{tool:?}");
        }
    }
}
