//! Records each project's input metadata before and after a check.

use fastgate_base::fs::inspect::{self, Identity};
use fastgate_base::fs::{Beneath, file};
#[cfg(target_os = "linux")]
use rustix::fs::{Mode, OFlags, ResolveFlags, openat2};
#[cfg(target_os = "linux")]
use rustix::io::Errno;
use std::collections::BTreeMap;
#[cfg(target_os = "linux")]
use std::fs::File;
use std::fs::Metadata;
use std::io;
#[cfg(target_os = "linux")]
use std::path::Component;
use std::path::Path;

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct Snapshot(BTreeMap<String, Option<Identity>>);

impl Snapshot {
    pub fn take<'a>(
        root: &Path,
        paths: impl IntoIterator<Item = &'a String>,
    ) -> Result<Self, String> {
        let mut snapshot = Self::default();
        snapshot.extend(root, paths.into_iter().cloned())?;
        Ok(snapshot)
    }

    /// Adds newly discovered files without resetting an earlier observation.
    pub fn extend(
        &mut self,
        root: &Path,
        paths: impl IntoIterator<Item = String>,
    ) -> Result<(), String> {
        let reader = MetadataReader::open(root)?;
        for path in paths {
            if let std::collections::btree_map::Entry::Vacant(slot) = self.0.entry(path) {
                let entry = reader
                    .read(Path::new(slot.key()))
                    .map_err(|e| format!("`{}` could not be inspected: {e}", slot.key()))?;
                // Directory metadata moves when another run writes an unrelated report.
                // Git can also list a submodule as one directory entry.
                let identity = entry
                    .filter(|meta| !meta.is_dir())
                    .as_ref()
                    .map(|meta| Identity::from_path(&root.join(slot.key()), meta))
                    .transpose()
                    .map_err(|e| format!("could not identify the input: {e}"))?;
                slot.insert(identity);
            }
        }
        reader.verify()
    }

    /// This look at the paths that `keep` keeps.
    pub fn only(&self, keep: impl Fn(&str) -> bool) -> Self {
        let kept = self.0.iter().filter(|(path, _)| keep(path));
        Self(
            kept.map(|(path, seen)| (path.clone(), seen.clone()))
                .collect(),
        )
    }

    /// Adds what `later` saw of the paths that this look does not hold.
    pub fn join(&mut self, later: Self) {
        for (path, seen) in later.0 {
            self.0.entry(path).or_insert(seen);
        }
    }

    /// The same paths as they are now, below the same `root`.
    pub fn again(&self, root: &Path) -> Result<Self, String> {
        Self::take(root, self.paths())
    }

    pub(crate) fn paths(&self) -> impl Iterator<Item = &String> {
        self.0.keys()
    }

    pub fn contains(&self, path: &str) -> bool {
        self.0.contains_key(path)
    }

    pub fn has_file(&self, path: &str) -> bool {
        self.0.get(path).is_some_and(Option::is_some)
    }

    pub(super) fn expected(&self, path: &str) -> Option<&Option<Identity>> {
        self.0.get(path)
    }

    pub fn changed_since(&self, earlier: &Snapshot) -> Vec<&str> {
        self.0
            .iter()
            .filter(|(p, stamp)| earlier.0.get(*p) != Some(stamp))
            .map(|(p, _)| p.as_str())
            .collect()
    }
}

/// A resolved checker config, when present, must be a regular file.
pub(crate) fn check_configs<'a>(
    root: &Path,
    paths: impl IntoIterator<Item = &'a String>,
) -> Result<(), String> {
    let reader = MetadataReader::open(root)?;
    for path in paths {
        let entry = reader
            .read(Path::new(path))
            .map_err(|e| format!("`{path}` could not be inspected: {e}"))?;
        if entry.is_some_and(|meta| !meta.is_file()) {
            return Err(format!("`{path}` is not a regular config file"));
        }
    }
    reader.verify()
}

/// Looks at files of a project in one lookup each, which refuses a link in a folder above the file
/// and names the file's own link.
pub(super) struct MetadataReader<'a> {
    root: &'a Path,
    directory: Beneath,
}

impl<'a> MetadataReader<'a> {
    pub(super) fn open(root: &'a Path) -> Result<Self, String> {
        let directory = Beneath::open(root)
            .map_err(|e| format!("the project directory could not be opened: {e}"))?;
        Ok(Self { root, directory })
    }

    pub(super) fn read(&self, path: &Path) -> io::Result<Option<Metadata>> {
        let full = self.root.join(path);
        if let Ok(relative) = full.strip_prefix(self.root) {
            return self.read_relative(relative);
        }
        match std::fs::symlink_metadata(full) {
            Ok(meta) => Ok(Some(meta)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    #[cfg(target_os = "linux")]
    fn read_relative(&self, path: &Path) -> io::Result<Option<Metadata>> {
        let mut parts = path
            .components()
            .filter(|part| *part != Component::CurDir)
            .peekable();
        if parts.peek().is_none() {
            return Err(io::Error::other("expected a path within the project"));
        }
        if !parts.all(|part| matches!(part, Component::Normal(_))) {
            return Err(io::Error::other("path escapes the project"));
        }
        // O_NOFOLLOW retains the leaf's own identity when it is a link. The
        // resolution policy refuses links in its ancestors in the same lookup.
        match openat2(
            self.directory.folder(),
            path,
            OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS,
        ) {
            Ok(file) => File::from(file).metadata().map(Some),
            Err(Errno::NOENT) => Ok(None),
            Err(Errno::LOOP | Errno::NOTDIR) => Err(io::Error::other(
                "an ancestor is a link or is not a directory",
            )),
            Err(Errno::NOSYS) => inspect::metadata(self.root, path),
            Err(e) => Err(e.into()),
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn read_relative(&self, path: &Path) -> io::Result<Option<Metadata>> {
        inspect::metadata(self.root, path)
    }

    pub(super) fn verify(&self) -> Result<(), String> {
        let pinned = file::id_from_file(self.directory.folder());
        let current = file::id_following(self.root);
        if pinned.into_iter().zip(current).any(|(old, new)| old == new) {
            Ok(())
        } else {
            Err("the project directory changed while its inputs were inspected".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn a_snapshot_refuses_a_project_directory_replaced_during_the_walk() {
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path().join("project");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("first.rs"), "old").unwrap();
        std::fs::write(root.join("second.rs"), "old").unwrap();
        let files = ["first.rs".to_owned(), "second.rs".to_owned()];
        let paths = files.iter().inspect(|file| {
            if file.as_str() == "second.rs" {
                std::fs::rename(&root, workspace.path().join("previous")).unwrap();
                std::fs::create_dir(&root).unwrap();
                std::fs::write(root.join("second.rs"), "new").unwrap();
            }
        });
        assert!(Snapshot::take(&root, paths).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_snapshot_binds_a_leaf_link_and_refuses_an_ancestor_link() {
        use std::os::unix::fs::symlink;

        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("x.rs"), "outside").unwrap();
        symlink(outside.path(), root.path().join("link")).unwrap();
        let leaf = ["link".to_owned()];
        let linked = Snapshot::take(root.path(), &leaf).unwrap();
        assert!(linked.has_file("link"));
        assert!(Snapshot::take(root.path(), &["link/x.rs".to_owned()]).is_err());
        std::fs::remove_file(root.path().join("link")).unwrap();
        let absent = Snapshot::take(root.path(), &leaf).unwrap();
        assert_eq!(absent.changed_since(&linked), ["link"]);
        assert!(!absent.has_file("link"));
    }

    #[cfg(unix)]
    #[test]
    fn content_the_executable_bit_and_absence_each_change_a_snapshot() {
        let dir = tempfile::tempdir().expect("temp");
        let f = dir.path().join("a.py");
        std::fs::write(&f, "x").expect("write");
        let paths = ["a.py".to_owned(), "none.py".to_owned()];
        let first = Snapshot::take(dir.path(), &paths).expect("first");
        assert!(
            Snapshot::take(dir.path(), &paths)
                .expect("again")
                .changed_since(&first)
                .is_empty()
        );
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        let exec = Snapshot::take(dir.path(), &paths).expect("exec");
        assert_eq!(exec.changed_since(&first), ["a.py"]);
        std::fs::write(dir.path().join("none.py"), "").expect("create");
        let made = Snapshot::take(dir.path(), &paths).expect("made");
        assert_eq!(made.changed_since(&exec), ["none.py"]);
    }
}
