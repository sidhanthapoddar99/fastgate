//! Records each project's input metadata before and after a check.

use fast_gate_findings::input::{self, Identity};
use std::collections::BTreeMap;
use std::io;
use std::path::Path;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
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

    pub fn paths(&self) -> impl Iterator<Item = &String> {
        self.0.keys()
    }

    pub fn changed_since(&self, earlier: &Snapshot) -> Vec<&str> {
        self.0
            .iter()
            .filter(|(p, stamp)| earlier.0.get(*p) != Some(stamp))
            .map(|(p, _)| p.as_str())
            .collect()
    }
}

fn stamp(root: &Path, path: &Path) -> io::Result<Option<Identity>> {
    let full = root.join(path);
    let entry = match full.strip_prefix(root) {
        Ok(relative) => input::metadata(root, relative)?,
        Err(_) => match std::fs::symlink_metadata(&full) {
            Ok(meta) => Some(meta),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        },
    };
    // A directory's metadata changes when another run publishes an unrelated report, and
    // Git can list a submodule as one entry. Check only file entries.
    Ok(entry
        .filter(|meta| !meta.is_dir())
        .as_ref()
        .map(Identity::from))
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
