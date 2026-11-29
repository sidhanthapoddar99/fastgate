//! A digest of each file a run depends on, taken before the tool runs and again after. Equal
//! snapshots show that the tool read the content the cache key names; a file that changed between
//! them, by the tool or by anyone else, means the run's answer is not about that content, so it is
//! neither trusted nor kept.

use fast_gate_findings::{Digest, KeyBuilder};
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

/// Each path's digest, or `None` for a path with nothing there.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Snapshot(BTreeMap<String, Option<Digest>>);

impl Snapshot {
    /// The digest of each of `paths`, relative to `root` or absolute. A file is its content and its
    /// executable bit, a link its target, a folder its name alone. `Err` when a path is there but
    /// cannot be read.
    pub fn take<'a>(
        root: &Path,
        paths: impl IntoIterator<Item = &'a String>,
    ) -> Result<Self, String> {
        let mut out = BTreeMap::new();
        for p in paths {
            out.insert(
                p.clone(),
                digest_of(&root.join(p)).map_err(|e| format!("`{p}` could not be read: {e}"))?,
            );
        }
        Ok(Self(out))
    }

    pub fn get(&self, path: &str) -> Option<&Digest> {
        self.0.get(path).and_then(Option::as_ref)
    }

    /// Every path whose digest differs from `earlier`'s.
    pub fn changed_since(&self, earlier: &Snapshot) -> Vec<&str> {
        self.0
            .iter()
            .filter(|(p, d)| earlier.0.get(*p) != Some(d))
            .map(|(p, _)| p.as_str())
            .collect()
    }

    /// Each path with something there and its digest, in path order.
    pub fn present(&self) -> impl Iterator<Item = (&str, &Digest)> {
        self.0
            .iter()
            .filter_map(|(p, d)| d.as_ref().map(|d| (p.as_str(), d)))
    }
}

fn digest_of(path: &Path) -> std::io::Result<Option<Digest>> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let b = KeyBuilder::default();
    let b = if meta.file_type().is_symlink() {
        b.part(
            "link",
            std::fs::read_link(path)?.as_os_str().as_encoded_bytes(),
        )
    } else if meta.is_dir() {
        b.part("folder", b"")
    } else {
        let exec = meta.permissions().mode() & 0o111 != 0;
        b.part("exec", &[u8::from(exec)])
            .part("content", &std::fs::read(path)?)
    };
    Ok(Some(b.finish()))
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(first.present().count(), 1);
    }
}
