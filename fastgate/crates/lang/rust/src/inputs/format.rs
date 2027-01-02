//! rustfmt resolves configuration independently for each source operand.

use super::{Documents, document, packages, regular};
use fastgate_workspace::check::Unit;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub(crate) const CONFIGS: [&str; 2] = [".rustfmt.toml", "rustfmt.toml"];

pub(crate) fn format_sources<'a>(
    unit: &Unit,
    files: &'a [String],
) -> Result<impl Iterator<Item = &'a str>, String> {
    let entries = fastgate_workspace::check::paths::entries(unit)?;
    Ok(files.iter().map(String::as_str).filter(move |file| {
        crate::rustfmt::operand(file) && entries.iter().any(|entry| entry.matches(unit, file))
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
    let mut walk = Walk::new(root, None);
    for folder in folders {
        walk.folder(&folder, watched)?;
    }
    Ok(())
}

/// rustfmt's config and Cargo's manifest, as each tool finds them: in the folder, else in the
/// folder above it. A folder's answer therefore serves every folder below it, and one walk keeps
/// each answer, so each candidate is checked once and the watch holds what each folder alone
/// would add: its own candidates, and its parent's only when it has none.
pub(crate) struct Walk<'a> {
    root: &'a Path,
    /// The changed files, for [`Folder::changed`].
    changes: Option<&'a BTreeSet<String>>,
    configs: BTreeMap<PathBuf, Nearest>,
    manifests: BTreeMap<PathBuf, Nearest>,
    /// The person's own folders, which rustfmt reads after every folder above the source.
    beyond: Option<Nearest>,
    /// Each manifest whose workspace was looked for, and whether a file read for that changed.
    workspaces: BTreeMap<PathBuf, bool>,
    documents: Documents,
}

/// What decides how rustfmt reads the sources of one folder.
pub(crate) struct Folder {
    pub config: Option<PathBuf>,
    /// The nearest `Cargo.toml` at or above the folder inside the root.
    pub manifest: Option<PathBuf>,
    /// Whether a file that was looked at for either changed.
    pub changed: bool,
}

/// The first file that a climb found, and whether a candidate on the way to it changed.
#[derive(Clone, Default)]
struct Nearest {
    found: Option<PathBuf>,
    changed: bool,
}

impl Nearest {
    /// Keeps this answer for each folder that was climbed to reach it, with the candidates of the
    /// folder and of those above it, and returns the lowest folder's.
    fn kept(mut self, climbed: Vec<(PathBuf, bool)>, known: &mut BTreeMap<PathBuf, Self>) -> Self {
        for (dir, changed) in climbed.into_iter().rev() {
            self.changed |= changed;
            known.insert(dir, self.clone());
        }
        self
    }
}

impl<'a> Walk<'a> {
    pub(crate) fn new(root: &'a Path, changes: Option<&'a BTreeSet<String>>) -> Self {
        Self {
            root,
            changes,
            configs: BTreeMap::new(),
            manifests: BTreeMap::new(),
            beyond: None,
            workspaces: BTreeMap::new(),
            documents: Documents::default(),
        }
    }

    /// What rustfmt takes for a source in `folder`, with every file it consults and the manifests
    /// that give its edition put in `watched`, unless this walk put them there before.
    pub(crate) fn folder(
        &mut self,
        folder: &Path,
        watched: &mut BTreeSet<PathBuf>,
    ) -> Result<Folder, String> {
        let config = self.config(folder, watched)?;
        let manifest = self.manifest(folder, watched)?;
        let workspace = match &manifest.found {
            Some(path) => self.workspace(path, watched)?,
            None => false,
        };
        Ok(Folder {
            changed: config.changed || manifest.changed || workspace,
            config: config.found,
            manifest: manifest.found,
        })
    }

    fn workspace(
        &mut self,
        manifest: &Path,
        watched: &mut BTreeSet<PathBuf>,
    ) -> Result<bool, String> {
        if let Some(known) = self.workspaces.get(manifest) {
            return Ok(*known);
        }
        let mut read = BTreeSet::new();
        let workspace = packages::workspace(manifest, &mut self.documents, &mut read)?;
        read.extend(workspace);
        let changed = read.iter().any(|path| self.is_changed(path));
        watched.append(&mut read);
        self.workspaces.insert(manifest.to_owned(), changed);
        Ok(changed)
    }

    fn config(
        &mut self,
        folder: &Path,
        watched: &mut BTreeSet<PathBuf>,
    ) -> Result<Nearest, String> {
        let mut climbed = Vec::new();
        let mut answer = None;
        for dir in folder.ancestors() {
            if let Some(known) = self.configs.get(dir) {
                answer = Some(known.clone());
                break;
            }
            let own = self.first_regular(dir, &CONFIGS, watched)?;
            climbed.push((dir.to_path_buf(), own.changed));
            if own.found.is_some() {
                answer = Some(own);
                break;
            }
        }
        let answer = match answer {
            Some(answer) => answer,
            None => self.beyond(watched)?,
        };
        Ok(answer.kept(climbed, &mut self.configs))
    }

    fn beyond(&mut self, watched: &mut BTreeSet<PathBuf>) -> Result<Nearest, String> {
        if let Some(known) = &self.beyond {
            return Ok(known.clone());
        }
        let home = std::env::home_dir().filter(|path| path.is_absolute());
        let own = own_config(std::env::consts::OS, home.as_deref(), &|name| {
            std::env::var_os(name)
        });
        let mut nearest = Nearest::default();
        for dir in home.iter().chain(own.iter()) {
            let at = self.first_regular(dir, &CONFIGS, watched)?;
            nearest.changed |= at.changed;
            nearest.found = at.found;
            if nearest.found.is_some() {
                break;
            }
        }
        self.beyond = Some(nearest.clone());
        Ok(nearest)
    }

    fn manifest(
        &mut self,
        folder: &Path,
        watched: &mut BTreeSet<PathBuf>,
    ) -> Result<Nearest, String> {
        let mut climbed = Vec::new();
        let mut answer = Nearest::default();
        let inside = |dir: &&Path| dir.starts_with(self.root);
        for dir in folder.ancestors().take_while(inside) {
            if let Some(known) = self.manifests.get(dir) {
                answer = known.clone();
                break;
            }
            let own = self.first_regular(dir, &["Cargo.toml"], watched)?;
            climbed.push((dir.to_path_buf(), own.changed));
            if own.found.is_some() {
                answer = own;
                break;
            }
        }
        Ok(answer.kept(climbed, &mut self.manifests))
    }

    /// The first of `names` in `dir` that is a regular file, with each one consulted put in
    /// `watched`.
    fn first_regular(
        &self,
        dir: &Path,
        names: &[&str],
        watched: &mut BTreeSet<PathBuf>,
    ) -> Result<Nearest, String> {
        let mut nearest = Nearest::default();
        for name in names {
            let candidate = dir.join(name);
            watched.insert(candidate.clone());
            nearest.changed |= self.is_changed(&candidate);
            if regular(&candidate)? {
                nearest.found = Some(candidate);
                break;
            }
        }
        Ok(nearest)
    }

    fn is_changed(&self, path: &Path) -> bool {
        let shown = || fastgate_lint::inputs::configs::shown(self.root, path);
        self.changes
            .is_some_and(|changes| changes.contains(&shown()))
    }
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
            .map(|folder| {
                Walk::new(root, None)
                    .folder(folder, &mut alone)
                    .unwrap()
                    .config
            })
            .collect();
        assert_eq!(found[1], Some(root.join("a/b/c/.rustfmt.toml")));
        assert_eq!(found[2], Some(root.join("a/rustfmt.toml")));
        for order in [folders.clone(), folders.iter().rev().cloned().collect()] {
            let mut walk = Walk::new(root, None);
            let mut shared = BTreeSet::new();
            for folder in &order {
                let config = walk.folder(folder, &mut shared).unwrap().config;
                let index = folders.iter().position(|each| each == folder).unwrap();
                assert_eq!(config, found[index], "{}", folder.display());
            }
            assert_eq!(shared, alone);
        }
    }

    /// A folder counts as changed exactly when a file that a walk of it alone looks at changed.
    #[test]
    fn a_shared_walk_knows_which_folders_a_changed_config_reaches() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        for (path, body) in [
            ("Cargo.toml", "[workspace]\nmembers = ['a', 'a/b']\n"),
            ("a/Cargo.toml", "[package]\nname = 'a'\n"),
            (
                "a/b/Cargo.toml",
                "[package]\nname = 'b'\nworkspace = '../../own'\n",
            ),
            ("a/rustfmt.toml", "max_width = 80\n"),
            ("own/Cargo.toml", "[workspace]\n"),
        ] {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, body).unwrap();
        }
        let folders = ["", "a", "a/src", "a/src/deep", "a/b/src", "a/b", "c/src"];
        let mut reached = 0;
        for changed in [
            "Cargo.toml",
            "rustfmt.toml",
            ".rustfmt.toml",
            "a/Cargo.toml",
            "a/rustfmt.toml",
            "a/.rustfmt.toml",
            "a/src/rustfmt.toml",
            "a/b/Cargo.toml",
            "a/b/rustfmt.toml",
            "c/Cargo.toml",
            "own/Cargo.toml",
            "a/src/lib.rs",
        ] {
            let changes = BTreeSet::from([changed.to_owned()]);
            let mut walk = Walk::new(root, Some(&changes));
            for folder in folders {
                let mut watched = BTreeSet::new();
                let alone = Walk::new(root, None).folder(&root.join(folder), &mut watched);
                assert!(!alone.unwrap().changed, "nothing is known to have changed");
                let shared = walk.folder(&root.join(folder), &mut BTreeSet::new());
                let expected = watched.contains(&root.join(changed));
                assert_eq!(shared.unwrap().changed, expected, "{changed} for {folder}");
                reached += usize::from(expected);
            }
        }
        assert!(reached > 20, "{reached} folders reached");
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
