//! Records each project's input metadata before and after a check.

use fast_gate_findings::input::{self, Identity};
use std::collections::BTreeMap;
use std::fs::Metadata;
use std::io;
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
        for path in paths {
            if let std::collections::btree_map::Entry::Vacant(slot) = self.0.entry(path) {
                let observed = stamp(root, Path::new(slot.key()))
                    .map_err(|e| format!("`{}` could not be inspected: {e}", slot.key()))?;
                slot.insert(observed);
            }
        }
        Ok(())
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
    for path in paths {
        let entry = metadata(root, Path::new(path))
            .map_err(|e| format!("`{path}` could not be inspected: {e}"))?;
        if entry.is_some_and(|meta| !meta.is_file()) {
            return Err(format!("`{path}` is not a regular config file"));
        }
    }
    Ok(())
}

fn metadata(root: &Path, path: &Path) -> io::Result<Option<Metadata>> {
    let full = root.join(path);
    match full.strip_prefix(root) {
        Ok(relative) => input::metadata(root, relative),
        Err(_) => match std::fs::symlink_metadata(&full) {
            Ok(meta) => Ok(Some(meta)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        },
    }
}

fn stamp(root: &Path, path: &Path) -> io::Result<Option<Identity>> {
    // A directory's metadata changes when another run publishes an unrelated report, and
    // Git can list a submodule as one entry. Check only file entries.
    let entry = metadata(root, path)?.filter(|meta| !meta.is_dir());
    Ok(entry.as_ref().map(Identity::from))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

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
