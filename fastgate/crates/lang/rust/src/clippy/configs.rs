//! The config file that Clippy takes for each package, found the way Clippy finds it.
//!
//! Clippy names the config it read in what the compiler says of a crate, and says nothing when
//! there was none. So the choice is made once, before Cargo starts, and a crate that was built with
//! another one, or with none, is no evidence, however the file came and went meanwhile.

use fastgate_base::path::canonical;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const NAMES: [&str; 2] = [".clippy.toml", "clippy.toml"];

/// For the folder of each package that Clippy checks, the config it takes, `None` for none.
#[derive(Clone, Debug, Default)]
pub(crate) struct Configs(BTreeMap<PathBuf, Option<PathBuf>>);

impl Configs {
    /// The configs for the packages in `folders`. The search starts in `named`, the folder that
    /// `CLIPPY_CONF_DIR` names, and without one in the package's own.
    pub(super) fn of<'a>(folders: impl Iterator<Item = &'a Path>, named: Option<&Path>) -> Self {
        let there = |folder: &Path| canonical(folder).ok();
        let shared = named.map(|folder| there(folder).and_then(|folder| nearest(&folder)));
        let of = |folder: &'a Path| {
            let folder = there(folder)?;
            let config = shared.clone().unwrap_or_else(|| nearest(&folder));
            Some((folder, config))
        };
        Self(folders.filter_map(of).collect())
    }

    /// Each config that is there.
    pub(super) fn files(&self) -> BTreeSet<&Path> {
        self.0.values().flatten().map(PathBuf::as_path).collect()
    }

    /// Whether a crate of the package in `folder`, whose build read `paths`, had its config. Where
    /// there was none, Cargo itself builds a crate again whose config is gone.
    pub(crate) fn fit(&self, folder: &Path, paths: &BTreeSet<PathBuf>) -> bool {
        let Some(Some(config)) = self.0.get(folder) else {
            return true;
        };
        let mut named = (paths.iter()).filter(|path| path.file_name() == config.file_name());
        named.any(|path| canonical(path).is_ok_and(|path| path == *config))
    }
}

/// The first config in `folder` or in a folder above it.
fn nearest(folder: &Path) -> Option<PathBuf> {
    folder.ancestors().find_map(|dir| {
        let mut files = NAMES
            .iter()
            .filter_map(|name| canonical(dir.join(name)).ok());
        files.find(|file| !file.is_dir())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn a_crate_counts_only_with_the_config_that_clippy_takes_for_it() {
        let dir = tempfile::tempdir().unwrap();
        let root = canonical(dir.path()).unwrap();
        let (one, two, rules) = (root.join("one"), root.join("two"), root.join("rules"));
        for folder in [&one, &two, &rules] {
            fs::create_dir(folder).unwrap();
        }
        let (above, own) = (root.join("clippy.toml"), two.join(".clippy.toml"));
        for file in [
            &above,
            &own,
            &two.join("clippy.toml"),
            &rules.join("clippy.toml"),
        ] {
            fs::write(file, "").unwrap();
        }
        let folders = || [one.as_path(), two.as_path()].into_iter();
        let read = |paths: &[&PathBuf]| paths.iter().map(|&path| path.clone()).collect();

        let configs = Configs::of(folders(), None);
        assert_eq!(configs.files(), BTreeSet::from([above.as_path(), &own]));
        assert!(configs.fit(&one, &read(&[&one.join("lib.rs"), &above])));
        assert!(configs.fit(&two, &read(&[&own])));
        for wrong in [&[][..], &[&own], &[&rules.join("clippy.toml")]] {
            assert!(!configs.fit(&one, &read(wrong)), "{wrong:?}");
        }
        assert!(
            configs.fit(&rules, &read(&[])),
            "Clippy checks no such package"
        );

        let shared = Configs::of(folders(), Some(&rules));
        assert!(shared.fit(&two, &read(&[&rules.join("clippy.toml")])));
        assert!(!shared.fit(&two, &read(&[&own])));
    }
}
