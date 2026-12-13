//! What decides a lane's outside crates though Cargo does not track it: the variables that the
//! project sets for its builds, and the programs a build script finds on `PATH`. A lane keeps them
//! from its first build until it is emptied, and only a checkout that agrees builds there.

use fastgate_base::executable::is_executable;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Key {
    /// The hashes of the values that each variable has in the project's builds. A value can be a
    /// secret.
    variables: BTreeMap<String, BTreeSet<String>>,
    path: Vec<Folder>,
}

/// One folder of `PATH`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
enum Folder {
    Outside(PathBuf),
    /// A folder in a checkout: the programs in it, and the hash of each one's bytes.
    Checkout(BTreeMap<String, String>),
}

/// What a name on `PATH` leads to.
#[derive(PartialEq, Eq)]
enum Program<'a> {
    At(PathBuf),
    Holds(&'a str),
}

impl Folder {
    fn programs(&self) -> BTreeSet<String> {
        match self {
            Self::Outside(dir) => programs(dir).map(|(name, _)| name).collect(),
            Self::Checkout(programs) => programs.keys().cloned().collect(),
        }
    }

    fn program(&self, name: &str) -> Option<Program<'_>> {
        match self {
            Self::Outside(dir) => fs::canonicalize(dir.join(name)).ok().map(Program::At),
            Self::Checkout(programs) => programs.get(name).map(|hash| Program::Holds(hash)),
        }
    }
}

fn hash(bytes: &[u8]) -> String {
    fastgate_base::hex::encode(&Sha256::digest(bytes)[..])
}

fn programs(dir: &Path) -> impl Iterator<Item = (String, PathBuf)> {
    let files = fs::read_dir(dir).into_iter().flatten().flatten();
    files
        .map(|file| (file.file_name().to_string_lossy().into_owned(), file.path()))
        .filter(|(_, path)| is_executable(path))
}

impl Key {
    pub(super) fn add_variable(&mut self, name: &str, value: &str) {
        let values = self.variables.entry(name.to_owned()).or_default();
        values.insert(hash(value.as_bytes()));
    }

    /// Adds the folders of `search`, as a program started in `checkout` reads it.
    pub(super) fn add_path(&mut self, search: &OsStr, checkout: &Path) -> Result<(), String> {
        for dir in std::env::split_paths(search) {
            let dir = checkout.join(dir);
            let dir = fs::canonicalize(&dir).unwrap_or(dir);
            let folder = if dir.starts_with(checkout) {
                let hashed = programs(&dir).map(|(name, path)| {
                    let bytes = fs::read(&path);
                    let bytes = bytes.map_err(|why| format!("{}: {why}", path.display()))?;
                    Ok((name, hash(&bytes)))
                });
                Folder::Checkout(hashed.collect::<Result<_, String>>()?)
            } else {
                Folder::Outside(dir)
            };
            if !self.path.contains(&folder) {
                self.path.push(folder);
            }
        }
        Ok(())
    }

    /// The first folder that has each program.
    fn found(&self) -> BTreeMap<String, &Folder> {
        let mut found = BTreeMap::new();
        for folder in &self.path {
            for name in folder.programs() {
                found.entry(name).or_insert(folder);
            }
        }
        found
    }

    /// Says what differs, unless outside crates built under both keys are the same: each variable
    /// is equal, and no program name leads to two files. A name that one side lacks is a difference
    /// only for a checkout's program, because terminals add folders of their own.
    pub(super) fn agrees(&self, other: &Self) -> Result<(), String> {
        let names = self.variables.keys().chain(other.variables.keys());
        for name in names {
            if self.variables.get(name) != other.variables.get(name) {
                return Err(format!("another `{name}`"));
            }
        }
        if self.path == other.path {
            return Ok(());
        }
        let (ours, theirs) = (self.found(), other.found());
        let differs = |name: &&String| match (ours.get(*name), theirs.get(*name)) {
            (Some(one), Some(other)) => one != other && one.program(name) != other.program(name),
            (one, other) => matches!(one.or(other), Some(Folder::Checkout(_))),
        };
        match ours.keys().chain(theirs.keys()).find(differs) {
            Some(name) => Err(format!("another program `{name}` on `PATH`")),
            None => Ok(()),
        }
    }

    /// Adds the folders that only `other` has, so that the next checkout must agree with them too.
    pub(super) fn add(&mut self, other: &Self) {
        for folder in &other.path {
            if !self.path.contains(folder) {
                self.path.push(folder.clone());
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_name_that_leads_to_two_files_is_a_difference_and_a_folder_more_is_none() {
        let dir = tempfile::tempdir().expect("temp");
        let root = fs::canonicalize(dir.path()).expect("resolved");
        let program = |name: &str, text: &str| {
            let path = root.join(name);
            fs::create_dir_all(path.parent().expect("a folder")).expect("folder");
            fs::write(&path, text).expect("program");
            let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
            fs::set_permissions(path, mode).expect("mode");
        };
        program("a/bin/gen", "1");
        program("b/bin/gen", "1");
        program("c/bin/gen", "2");
        program("tools/cc", "cc");
        program("more/cc", "cc");
        std::os::unix::fs::symlink(root.join("tools"), root.join("link")).expect("link");
        let key = |checkout: &str, dirs: &[&str]| {
            let mut key = Key::default();
            let dirs = std::env::join_paths(dirs.iter().map(|dir| root.join(dir)));
            key.add_path(&dirs.expect("a path"), &root.join(checkout))
                .expect("a key");
            key
        };
        let mut a = key("a", &["a/bin", "tools"]);
        assert_eq!(a.agrees(&key("b", &["gone", "link", "b/bin"])), Ok(()));
        assert!(
            a.agrees(&key("c", &["c/bin"]))
                .is_err_and(|why| why.contains("`gen`"))
        );
        assert!(
            a.agrees(&key("b", &["a/bin"])).is_err(),
            "a file of another checkout"
        );
        assert!(
            a.agrees(&key("a", &["more"]))
                .is_err_and(|why| why.contains("`cc`"))
        );
        // What only one terminal has is no difference, but a program of the project's own is one.
        for (one, other) in [("a", &["a/bin", "tools"][..]), ("b", &["tools"])]
            .map(|(checkout, dirs)| key(checkout, dirs))
            .into_iter()
            .zip([key("b", &["more/none"]), a.clone()])
        {
            assert!(one.agrees(&other).is_err_and(|why| why.contains("`gen`")));
        }
        let mut bare = key("a", &["a/bin"]);
        bare.add(&a);
        a = bare;
        assert!(a.agrees(&key("a", &["more"])).is_err());
    }
}
