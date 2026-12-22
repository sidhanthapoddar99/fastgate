//! rustfmt resolves configuration independently for each source operand.

use super::{document, packages, regular};
use fastgate_workspace::check::Unit;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub(crate) fn format_sources<'a>(
    unit: &Unit,
    files: &'a [String],
) -> Result<impl Iterator<Item = &'a str>, String> {
    let entries = fastgate_workspace::check::paths::entries(unit)?;
    Ok(files.iter().map(String::as_str).filter(move |file| {
        file.ends_with(".rs") && entries.iter().any(|entry| entry.matches(unit, file))
    }))
}

/// Config discovery starts at the source directory. The watch needs each such
/// directory once and shares every answer of one walk between the folders below it.
pub(super) fn watch(
    unit: &Unit,
    root: &Path,
    files: &[String],
    watched: &mut BTreeSet<PathBuf>,
) -> Result<(), String> {
    let folders: BTreeSet<_> = format_sources(unit, files)?
        .filter_map(|file| root.join(file).parent().map(Path::to_path_buf))
        .collect();
    let mut walk = Walk::new(root);
    for folder in folders {
        walk.folder(&folder, watched)?;
    }
    Ok(())
}

pub(crate) fn format_configs(
    root: &Path,
    source: &Path,
) -> Result<(BTreeSet<PathBuf>, Option<PathBuf>), String> {
    let mut watched = BTreeSet::new();
    let Some(folder) = source.parent() else {
        return Ok((watched, None));
    };
    let effective = Walk::new(root).folder(folder, &mut watched)?;
    Ok((watched, effective))
}

pub(crate) fn manifest(root: &Path, source: &Path) -> Result<Option<PathBuf>, String> {
    let Some(folder) = source.parent() else {
        return Ok(None);
    };
    Walk::new(root).manifest(folder, &mut BTreeSet::new())
}

/// rustfmt's config and Cargo's manifest, as each tool finds them: in the folder, else in the
/// folder above it. A folder's answer therefore serves every folder below it, and one walk keeps
/// each answer, so each candidate is checked once and the watch holds what each folder alone
/// would add: its own candidates, and its parent's only when it has none.
struct Walk<'a> {
    root: &'a Path,
    configs: BTreeMap<PathBuf, Option<PathBuf>>,
    manifests: BTreeMap<PathBuf, Option<PathBuf>>,
    /// The person's own folders, which rustfmt reads after every folder above the source.
    beyond: Option<Option<PathBuf>>,
    workspaces: BTreeSet<PathBuf>,
}

impl<'a> Walk<'a> {
    fn new(root: &'a Path) -> Self {
        Self {
            root,
            configs: BTreeMap::new(),
            manifests: BTreeMap::new(),
            beyond: None,
            workspaces: BTreeSet::new(),
        }
    }

    /// The config rustfmt takes for a source in `folder`, with every file it consults and the
    /// manifests that give its edition put in `watched`.
    fn folder(
        &mut self,
        folder: &Path,
        watched: &mut BTreeSet<PathBuf>,
    ) -> Result<Option<PathBuf>, String> {
        let effective = self.config(folder, watched)?;
        if let Some(path) = self.manifest(folder, watched)?
            && self.workspaces.insert(path.clone())
            && let Some(workspace) = packages::workspace(&path, watched)?
        {
            watched.insert(workspace);
        }
        Ok(effective)
    }

    fn config(
        &mut self,
        folder: &Path,
        watched: &mut BTreeSet<PathBuf>,
    ) -> Result<Option<PathBuf>, String> {
        let mut climbed = Vec::new();
        let mut answer = None;
        for dir in folder.ancestors() {
            if let Some(known) = self.configs.get(dir) {
                answer = Some(known.clone());
                break;
            }
            climbed.push(dir.to_path_buf());
            if let Some(found) = first_regular(dir, &[".rustfmt.toml", "rustfmt.toml"], watched)? {
                answer = Some(Some(found));
                break;
            }
        }
        let answer = match answer {
            Some(answer) => answer,
            None => self.beyond(watched)?,
        };
        for dir in climbed {
            self.configs.insert(dir, answer.clone());
        }
        Ok(answer)
    }

    fn beyond(&mut self, watched: &mut BTreeSet<PathBuf>) -> Result<Option<PathBuf>, String> {
        if let Some(known) = &self.beyond {
            return Ok(known.clone());
        }
        let home = std::env::home_dir().filter(|path| path.is_absolute());
        let own = own_config(std::env::consts::OS, home.as_deref(), &|name| {
            std::env::var_os(name)
        });
        let mut found = None;
        for dir in home.iter().chain(own.iter()) {
            found = first_regular(dir, &[".rustfmt.toml", "rustfmt.toml"], watched)?;
            if found.is_some() {
                break;
            }
        }
        self.beyond = Some(found.clone());
        Ok(found)
    }

    /// The nearest `Cargo.toml` at or above `folder` inside the root.
    fn manifest(
        &mut self,
        folder: &Path,
        watched: &mut BTreeSet<PathBuf>,
    ) -> Result<Option<PathBuf>, String> {
        let mut climbed = Vec::new();
        let mut answer = None;
        for dir in folder
            .ancestors()
            .take_while(|dir| dir.starts_with(self.root))
        {
            if let Some(known) = self.manifests.get(dir) {
                answer = known.clone();
                break;
            }
            climbed.push(dir.to_path_buf());
            answer = first_regular(dir, &["Cargo.toml"], watched)?;
            if answer.is_some() {
                break;
            }
        }
        for dir in climbed {
            self.manifests.insert(dir, answer.clone());
        }
        Ok(answer)
    }
}

/// The first of `names` in `dir` that is a regular file, with each one consulted put in `watched`.
fn first_regular(
    dir: &Path,
    names: &[&str],
    watched: &mut BTreeSet<PathBuf>,
) -> Result<Option<PathBuf>, String> {
    for name in names {
        let candidate = dir.join(name);
        watched.insert(candidate.clone());
        if regular(&candidate)? {
            return Ok(Some(candidate));
        }
    }
    Ok(None)
}

/// The folder of the person's own rustfmt config on `os`: rustfmt takes it from
/// `dirs::config_dir()`, which is the roaming `APPDATA` on Windows, `Library/Application Support`
/// in the home on macOS, and the XDG config folder elsewhere.
fn own_config(
    os: &str,
    home: Option<&Path>,
    var: &dyn Fn(&str) -> Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    let absolute = |name: &str| {
        var(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    let config = match os {
        "windows" => absolute("APPDATA"),
        "macos" => home.map(|path| path.join("Library/Application Support")),
        _ => absolute("XDG_CONFIG_HOME").or_else(|| home.map(|path| path.join(".config"))),
    };
    config.map(|path| path.join("rustfmt"))
}

pub(crate) fn has_edition(config: &Path) -> Result<bool, String> {
    Ok(document(config)?.is_some_and(|doc| doc.get("edition").is_some()))
}

#[cfg(test)]
mod tests {
    use super::{Walk, own_config};
    use std::collections::BTreeSet;
    use std::ffi::OsString;
    use std::fs;
    use std::path::{Path, PathBuf};

    /// One walk shares each folder's answer with the folders below it, so it must watch what a
    /// walk of each folder alone watches and find the config each would find, in any order.
    #[test]
    fn a_shared_walk_watches_what_each_folder_alone_would() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        for (path, body) in [
            ("Cargo.toml", "[workspace]\nmembers = ['a', 'x/y']\n"),
            ("a/Cargo.toml", "[package]\nname = 'a'\n"),
            ("a/rustfmt.toml", "max_width = 80\n"),
            ("a/b/c/.rustfmt.toml", "max_width = 70\n"),
            ("x/y/Cargo.toml", "[package]\nname = 'y'\n"),
        ] {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, body).unwrap();
        }
        let folders = [
            "a/b/c/d",
            "a/b/c",
            "a/b",
            "a",
            "x/y/src/deep",
            "x/y/src",
            "x",
        ];
        let folders: Vec<_> = folders.iter().map(|folder| root.join(folder)).collect();
        for folder in &folders {
            fs::create_dir_all(folder).unwrap();
        }
        let mut alone = BTreeSet::new();
        let found: Vec<_> = folders
            .iter()
            .map(|folder| Walk::new(root).folder(folder, &mut alone).unwrap())
            .collect();
        assert_eq!(found[1], Some(root.join("a/b/c/.rustfmt.toml")));
        assert_eq!(found[2], Some(root.join("a/rustfmt.toml")));
        for order in [folders.clone(), folders.iter().rev().cloned().collect()] {
            let mut walk = Walk::new(root);
            let mut shared = BTreeSet::new();
            for folder in &order {
                let config = walk.folder(folder, &mut shared).unwrap();
                let index = folders.iter().position(|each| each == folder).unwrap();
                assert_eq!(config, found[index], "{}", folder.display());
            }
            assert_eq!(shared, alone);
        }
    }

    /// rustfmt takes a person's config from `dirs::config_dir()`, which differs on each system.
    #[test]
    fn the_person_s_own_config_is_where_rustfmt_looks_on_each_system() {
        let home = Path::new("/home/a");
        let var = |name: &str| match name {
            "XDG_CONFIG_HOME" => Some(OsString::from("/xdg")),
            "APPDATA" => Some(OsString::from("/roaming")),
            _ => None,
        };
        let none = |_: &str| None;
        let at = |os, var: &dyn Fn(&str) -> Option<OsString>| own_config(os, Some(home), var);
        assert_eq!(at("linux", &var), Some(PathBuf::from("/xdg/rustfmt")));
        assert_eq!(at("linux", &none), Some(home.join(".config/rustfmt")));
        assert_eq!(at("freebsd", &none), Some(home.join(".config/rustfmt")));
        let mac = home.join("Library/Application Support/rustfmt");
        assert_eq!(at("macos", &var), Some(mac));
        assert_eq!(at("windows", &var), Some(PathBuf::from("/roaming/rustfmt")));
        assert_eq!(at("windows", &none), None);
    }
}
