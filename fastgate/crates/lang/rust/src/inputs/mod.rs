//! Config resolution for Cargo, Clippy, and rustfmt.

pub(crate) mod cargo;
mod format;
mod packages;
pub(crate) mod runtime;
mod surroundings;

pub(crate) use cargo::Sources as CargoSources;
pub(crate) use format::{Folder as FormatFolder, Walk as FormatWalk, has_edition};
pub(crate) use surroundings::Surroundings;

use fastgate_workspace::check::{Tool, Unit};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

/// The config files the unit's tool reads for `files`, as project-root paths.
pub fn watch(unit: &Unit, root: &Path, files: &[String]) -> Result<BTreeSet<String>, String> {
    if unit.tool == Tool::Clippy {
        return clippy_inputs(unit, root, files).map(|(configs, _)| configs);
    }
    let mut watched = shared_configs(unit, root)?;
    format::watch(unit, root, files, &mut watched)?;
    Ok(shown(root, &watched))
}

/// The configs Clippy reads and the project files of the packages it builds.
pub fn clippy_inputs(
    unit: &Unit,
    root: &Path,
    project_files: &[String],
) -> Result<(BTreeSet<String>, Vec<String>), String> {
    let mut configs = shared_configs(unit, root)?;
    let packages = packages::watch(unit, root, project_files, &mut configs)?;
    Ok((
        shown(root, &configs),
        package_files(root, &packages, project_files),
    ))
}

/// The variable that names the folder where Clippy looks for its config first.
pub(crate) const CLIPPY_CONF_DIR: &str = "CLIPPY_CONF_DIR";

/// The folder that `CLIPPY_CONF_DIR` names for the crates of `workspace` when Cargo checks `unit`:
/// Cargo starts the compiler in the workspace's folder, with what its configs add.
pub(crate) fn clippy_dir(
    unit: &Unit,
    root: &Path,
    workspace: &Path,
) -> Result<Option<PathBuf>, String> {
    let given = |name: &str| std::env::var_os(name);
    let mut added = runtime::additions(&unit.cwd(root), given, |_, _| Ok(()))?;
    let named = added.remove(CLIPPY_CONF_DIR).map(Into::into);
    let named = named.or_else(|| given(CLIPPY_CONF_DIR));
    Ok(named.map(|folder: std::ffi::OsString| workspace.join(folder)))
}

/// The project files under the package folders, in their order. A package outside the checkout
/// holds none. A sorted list keeps each folder's files together, so each folder is one range found
/// by search; any other order looks up each file's few folders.
fn package_files(
    root: &Path,
    packages: &BTreeSet<PathBuf>,
    project_files: &[String],
) -> Vec<String> {
    let folders = folder_prefixes(root, packages);
    if project_files.is_sorted() {
        return in_ranges(&folders, project_files);
    }
    project_files
        .iter()
        .filter(|file| {
            let mut prefixes = file.match_indices('/').map(|(end, _)| &file[..=end]);
            folders.contains("") || prefixes.any(|prefix| folders.contains(prefix))
        })
        .cloned()
        .collect()
}

/// Each package folder inside the checkout as the start its project files' names share, such as
/// `a/b/`, and `` for the checkout's own folder.
fn folder_prefixes(root: &Path, packages: &BTreeSet<PathBuf>) -> BTreeSet<String> {
    packages
        .iter()
        .filter_map(|folder| folder.strip_prefix(root).ok())
        .filter_map(|folder| {
            let parts = folder
                .components()
                .map(|part| part.as_os_str().to_str())
                .collect::<Option<Vec<_>>>()?;
            Some(parts.iter().map(|part| format!("{part}/")).collect())
        })
        .collect()
}

/// The files of a sorted list whose names start with one of `prefixes`, each once, in order.
fn in_ranges(prefixes: &BTreeSet<String>, sorted: &[String]) -> Vec<String> {
    let mut ranges = prefixes
        .iter()
        .map(|prefix| {
            let start = sorted.partition_point(|file| file.as_str() < prefix.as_str());
            let len = sorted[start..].partition_point(|file| file.starts_with(prefix.as_str()));
            (start, start + len)
        })
        .collect::<Vec<_>>();
    ranges.sort_unstable();
    let mut files = Vec::new();
    let mut end = 0;
    for (start, stop) in ranges {
        let start = start.max(end);
        if start < stop {
            files.extend_from_slice(&sorted[start..stop]);
            end = stop;
        }
    }
    files
}

fn shown(root: &Path, paths: &BTreeSet<PathBuf>) -> BTreeSet<String> {
    paths
        .iter()
        .map(|path| fastgate_lint::inputs::configs::shown(root, path))
        .collect()
}

pub(crate) fn shared_configs(unit: &Unit, root: &Path) -> Result<BTreeSet<PathBuf>, String> {
    let cwd = unit.cwd(root);
    let mut watched = BTreeSet::new();
    cargo::watch(&cwd, &mut watched)?;
    for folder in cwd.ancestors() {
        watched.extend(["rust-toolchain.toml", "rust-toolchain"].map(|name| folder.join(name)));
    }
    Ok(watched)
}

/// [`cargo_configs_from`] for the environment `env`.
#[cfg(test)]
fn cargo_configs(cwd: &Path, env: &BTreeMap<String, String>) -> Result<BTreeSet<PathBuf>, String> {
    let given = |name: &str| fastgate_base::env::lookup(env, name).map(std::ffi::OsString::from);
    cargo_configs_from(cwd, given)
}

/// Every Cargo config Cargo would read from `cwd` when it runs with the variables `given`, in its
/// folders up and in the home they give it, with the files they include, absent ones included. A
/// home that they do not place is an error, because Cargo would read a config this cannot name.
pub(crate) fn cargo_configs_from(
    cwd: &Path,
    given: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> Result<BTreeSet<PathBuf>, String> {
    let mut configs = BTreeSet::new();
    cargo::watch_from(cwd, given, &mut configs)?
        .ok_or("the target's environment places no Cargo home")?;
    Ok(configs)
}

/// Check the entire path before reading it, including absent candidates and linked ancestors.
fn regular(path: &Path) -> Result<bool, String> {
    if fastgate_base::forbidden(path) {
        return Err(format!("refused Rust config {}", path.display()));
    }
    match fastgate_base::fs::inspect::absolute(path) {
        Ok(Some(meta)) if meta.is_file() => Ok(true),
        Ok(None) => Ok(false),
        _ => Err(format!("could not verify Rust config {}", path.display())),
    }
}

pub(crate) fn document(path: &Path) -> Result<Option<toml::Value>, String> {
    let Some(text) = text(path)? else {
        return Ok(None);
    };
    #[cfg(test)]
    PARSED.with(|parsed| parsed.borrow_mut().push(path.to_owned()));
    toml::from_str(&text)
        .map(Some)
        .map_err(|_| format!("could not parse Rust config {}", path.display()))
}

/// The configs of one look, each parsed once: every member of a workspace asks for its root manifest.
#[derive(Default)]
struct Documents(BTreeMap<PathBuf, Option<Rc<toml::Value>>>);

impl Documents {
    fn get(&mut self, path: &Path) -> Result<Option<Rc<toml::Value>>, String> {
        if let Some(known) = self.0.get(path) {
            return Ok(known.clone());
        }
        let read = document(path)?.map(Rc::new);
        self.0.insert(path.to_owned(), read.clone());
        Ok(read)
    }
}

#[cfg(test)]
thread_local! {
    static PARSED: std::cell::RefCell<Vec<PathBuf>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// How often this thread parsed a config below `folder`, so a test can prove that one answer serves
/// many files.
#[cfg(test)]
pub(crate) fn parsed_below(folder: &Path) -> usize {
    PARSED.with(|parsed| {
        let parsed = parsed.borrow();
        parsed
            .iter()
            .filter(|path| path.starts_with(folder))
            .count()
    })
}

/// The text of the Rust config at `path`, `None` when there is none.
pub(crate) fn text(path: &Path) -> Result<Option<String>, String> {
    let file = match fastgate_lint::inputs::verified::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(format!("could not open Rust config {}", path.display())),
    };
    let bytes = fastgate_base::fs::regular::read_from(file, 1024 * 1024)
        .map_err(|_| format!("could not read Rust config {}", path.display()))?;
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| format!("Rust config {} is not UTF-8", path.display()))
}

fn relative(folder: &Path, name: &str) -> Result<PathBuf, String> {
    let tail = Path::new(name);
    if tail
        .components()
        .skip_while(|part| matches!(part, Component::CurDir | Component::ParentDir))
        .any(|part| part == Component::ParentDir)
    {
        return Err(format!(
            "could not verify a parent step inside Rust config path {name}"
        ));
    }
    Ok(fastgate_diag::findings::finding::lexical(
        &folder.join(tail),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    struct Workspace(tempfile::TempDir);

    impl Workspace {
        fn new() -> Self {
            let workspace = Self(tempfile::tempdir().unwrap());
            workspace.write(
                "Cargo.toml",
                "[workspace]\nmembers = ['a', 'b', 'shared']\n",
            );
            for name in ["a", "b", "shared"] {
                workspace.write(
                    &format!("{name}/Cargo.toml"),
                    &format!("[package]\nname = '{name}'\n"),
                );
            }
            for name in ["a", "b"] {
                workspace.write(&format!("{name}/src/lib.rs"), "");
            }
            workspace.write(
                "a/Cargo.toml",
                "[package]\nname = 'a'\n[dependencies]\nshared = { path = '../shared' }\n",
            );
            workspace
        }

        fn write(&self, name: &str, body: &str) {
            let path = self.0.path().join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, body).unwrap();
        }

        fn watch(&self, tool: Tool, paths: &[&str], args: &[&str]) -> BTreeSet<String> {
            let unit = Unit {
                name: tool.name().into(),
                tool,
                root: String::new(),
                paths: paths.iter().map(|s| s.to_string()).collect(),
                args: args.iter().map(|s| s.to_string()).collect(),
                version: "1.0".into(),
                launcher: Vec::new(),
                executable: None,
                project_file: None,
                clippy: Default::default(),
                incremental: false,
            };
            let files = ["a/src/lib.rs", "b/src/lib.rs", "shared/Cargo.toml"].map(str::to_owned);
            watch(&unit, self.0.path(), &files).unwrap()
        }
    }

    /// Cargo looks for the workspace in every folder above a package, and takes the path of an
    /// override in a config from the folder that holds its `.cargo`.
    #[test]
    fn clippy_watches_the_manifests_that_other_workspaces_and_overrides_bring_in() {
        let place = tempfile::tempdir().unwrap();
        let outer = place.path();
        let write = |name: &str, body: &str| {
            let path = outer.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, body).unwrap();
        };
        write(
            "away/Cargo.toml",
            "[workspace]\nmembers = ['extra']\n[workspace.dependencies]\nlow = { path = 'low' }\n",
        );
        write(
            "away/extra/Cargo.toml",
            "[package]\nname = 'extra'\n[dependencies]\nlow.workspace = true\n",
        );
        for name in ["away/low", "replaced", "project/patched", "project/swapped"] {
            let text = format!("[package]\nname = '{}'\n", name.rsplit('/').next().unwrap());
            write(&format!("{name}/Cargo.toml"), &text);
        }
        write(
            "project/Cargo.toml",
            "[workspace]\n[package]\nname = 'top'\n[dependencies]\nextra = { path = '../away/extra' }\n\
             [replace]\n'replaced:0.1.0' = { path = '../replaced' }\n",
        );
        write(
            "project/.cargo/config.toml",
            "paths = ['swapped']\n[patch.crates-io]\npatched = { path = 'patched' }\n",
        );
        let unit = Unit {
            name: "clippy".into(),
            tool: Tool::Clippy,
            root: String::new(),
            paths: vec![".".into()],
            args: Vec::new(),
            version: "1.0".into(),
            launcher: Vec::new(),
            executable: None,
            project_file: None,
            clippy: Default::default(),
            incremental: false,
        };
        let root = outer.join("project");
        let watched = watch(&unit, &root, &[]).unwrap();
        for name in [
            "away",
            "away/extra",
            "away/low",
            "replaced",
            "project/patched",
            "project/swapped",
        ] {
            let manifest = outer.join(name).join("Cargo.toml");
            let shown = fastgate_lint::inputs::configs::shown(&root, &manifest);
            assert!(watched.contains(&shown), "{shown}: {watched:#?}");
        }
    }

    #[test]
    fn cargo_config_inputs_use_the_platform_home_and_prefer_cargo_home() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let unix = root.join("unix/.cargo/config.toml");
        let windows = root.join("windows/.cargo/config.toml");
        let custom = root.join("custom/config.toml");
        for path in [&unix, &windows, &custom] {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "").unwrap();
        }
        let mut env = BTreeMap::from([
            (
                "HOME".into(),
                root.join("unix").to_str().unwrap().to_owned(),
            ),
            (
                "UserProfile".into(),
                root.join("windows").to_str().unwrap().to_owned(),
            ),
        ]);
        let (selected, other) = if cfg!(windows) {
            (&windows, &unix)
        } else {
            (&unix, &windows)
        };
        let watched = cargo_configs(root, &env).unwrap();
        assert!(
            watched.contains(selected) && !watched.contains(other),
            "{watched:?}"
        );
        let name = if cfg!(windows) {
            "Cargo_Home"
        } else {
            "CARGO_HOME"
        };
        env.insert(name.into(), "custom".into());
        let watched = cargo_configs(root, &env).unwrap();
        assert!(
            watched.contains(&custom) && !watched.contains(selected),
            "{watched:?}"
        );
    }

    #[test]
    fn clippy_watches_the_selected_package_and_its_local_dependency() {
        let workspace = Workspace::new();
        let watched = workspace.watch(Tool::Clippy, &[], &["--package=a"]);
        assert!(watched.contains("a/Cargo.toml"));
        assert!(watched.contains("a/clippy.toml"));
        assert!(watched.contains("shared/Cargo.toml"));
        assert!(watched.contains("shared/clippy.toml"));
        assert!(!watched.contains("b/Cargo.toml"));
        assert!(!watched.contains("b/clippy.toml"));
    }

    /// Each member asks for its own manifest and for the workspace's.
    #[test]
    fn a_look_parses_each_manifest_once() {
        let workspace = Workspace::new();
        let root = workspace.0.path();
        let before = parsed_below(root);
        let watched = workspace.watch(Tool::Clippy, &[], &[]);
        let manifests = watched.iter().filter(|path| path.ends_with("Cargo.toml"));
        let manifests = manifests.filter(|path| root.join(path).is_file()).count();
        assert!(manifests > 2, "{watched:?}");
        assert_eq!(parsed_below(root) - before, manifests, "{watched:?}");
    }

    #[test]
    fn clippy_builds_the_files_of_its_packages_alone() {
        let workspace = Workspace::new();
        let unit = Unit {
            name: "clippy".into(),
            tool: Tool::Clippy,
            root: String::new(),
            paths: Vec::new(),
            args: vec!["--package=a".into()],
            version: "1.0".into(),
            launcher: Vec::new(),
            executable: None,
            project_file: None,
            clippy: Default::default(),
            incremental: false,
        };
        let mut files = [
            "Cargo.toml",
            "a/src/lib.rs",
            "ab/x.rs",
            "b/src/lib.rs",
            "shared/Cargo.toml",
        ]
        .map(str::to_owned);
        let (_, built) = clippy_inputs(&unit, workspace.0.path(), &files).unwrap();
        assert_eq!(built, ["a/src/lib.rs", "shared/Cargo.toml"]);
        // In any other order the same files come, in that order.
        files.reverse();
        let (_, built) = clippy_inputs(&unit, workspace.0.path(), &files).unwrap();
        assert_eq!(built, ["shared/Cargo.toml", "a/src/lib.rs"]);
    }

    #[test]
    fn a_package_at_the_root_and_one_inside_it_give_each_file_once() {
        let root = Path::new("/w");
        let packages = BTreeSet::from([
            PathBuf::from("/w/"),
            PathBuf::from("/w/a/"),
            PathBuf::from("/x/"),
        ]);
        let files = ["Cargo.toml", "a/lib.rs", "a/z/m.rs", "b.rs"].map(str::to_owned);
        assert_eq!(package_files(root, &packages, &files), files);
        let inner = BTreeSet::from([PathBuf::from("/w/a/")]);
        assert_eq!(
            package_files(root, &inner, &files),
            ["a/lib.rs", "a/z/m.rs"]
        );
    }

    #[test]
    fn formatter_watches_configs_under_its_globs_and_the_explicit_workspace() {
        let workspace = Workspace::new();
        workspace.write(
            "a/Cargo.toml",
            "[package]\nname = 'a'\nworkspace = '../other'\n",
        );
        workspace.write("other/Cargo.toml", "[workspace]\nmembers = ['../a']\n");
        let watched = workspace.watch(Tool::Rustfmt, &["a/**/*.rs"], &[]);
        assert!(watched.contains("a/rustfmt.toml"));
        assert!(watched.contains("other/Cargo.toml"));
        assert!(!watched.contains("b/rustfmt.toml"));
        assert!(!watched.contains("b/Cargo.toml"));
    }
}
