//! Config resolution for Cargo, Clippy, and rustfmt.

mod cargo;
mod format;
mod packages;

pub(crate) use format::{format_configs, format_sources, has_edition, manifest};

use crate::{Tool, Unit};
use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

pub(super) fn watch(
    unit: &Unit,
    root: &Path,
    files: &[String],
) -> Result<BTreeSet<String>, String> {
    if unit.tool == Tool::Clippy {
        return clippy_inputs(unit, root, files).map(|(configs, _)| configs);
    }
    let mut watched = shared_configs(unit, root)?;
    match unit.tool {
        Tool::Rustfmt => {
            for file in format_sources(unit, files)? {
                let path = root.join(file);
                watched.extend(format_configs(root, &path)?.0);
            }
        }
        _ => unreachable!("Rust config resolver"),
    }
    Ok(shown(root, &watched))
}

pub(crate) fn clippy_inputs(
    unit: &Unit,
    root: &Path,
    project_files: &[String],
) -> Result<(BTreeSet<String>, Vec<String>), String> {
    let mut configs = shared_configs(unit, root)?;
    let packages = packages::watch(unit, root, project_files, &mut configs)?;
    let files = project_files
        .iter()
        .filter(|file| {
            let path = root.join(file);
            packages.iter().any(|folder| path.starts_with(folder))
        })
        .cloned()
        .collect();
    Ok((shown(root, &configs), files))
}

fn shown(root: &Path, paths: &BTreeSet<PathBuf>) -> BTreeSet<String> {
    paths
        .iter()
        .map(|path| super::configs::shown(root, path))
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

/// Check the entire path before reading it, including absent candidates and linked ancestors.
fn regular(path: &Path) -> Result<bool, String> {
    let relative = path
        .strip_prefix("/")
        .map_err(|_| "Rust config path is not absolute")?;
    if fastgate_observe::forbidden(path) {
        return Err(format!("refused Rust config {}", path.display()));
    }
    match fastgate_findings::input::metadata(Path::new("/"), relative) {
        Ok(Some(meta)) if meta.is_file() => Ok(true),
        Ok(None) => Ok(false),
        _ => Err(format!("could not verify Rust config {}", path.display())),
    }
}

pub(crate) fn document(path: &Path) -> Result<Option<toml::Value>, String> {
    use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat2};
    use rustix::io::Errno;
    if !path.is_absolute() || fastgate_observe::forbidden(path) {
        return Err(format!("refused Rust config {}", path.display()));
    }
    let file = match openat2(
        CWD,
        path,
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
    ) {
        Ok(fd) => std::fs::File::from(fd),
        Err(Errno::NOENT) => return Ok(None),
        Err(_) => return Err(format!("could not open Rust config {}", path.display())),
    };
    if !file.metadata().is_ok_and(|meta| meta.is_file()) {
        return Err(format!(
            "Rust config {} is not a regular file",
            path.display()
        ));
    }
    let bytes = fastgate_home::regular::read_from(file, 1024 * 1024)
        .map_err(|_| format!("could not read Rust config {}", path.display()))?;
    let text = std::str::from_utf8(&bytes).map_err(|_| "Rust config is not UTF-8")?;
    toml::from_str(text)
        .map(Some)
        .map_err(|_| format!("could not parse Rust config {}", path.display()))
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
    Ok(crate::finding::lexical(&folder.join(tail)))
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
            };
            let files = ["a/src/lib.rs", "b/src/lib.rs", "shared/Cargo.toml"].map(str::to_owned);
            watch(&unit, self.0.path(), &files).unwrap()
        }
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
