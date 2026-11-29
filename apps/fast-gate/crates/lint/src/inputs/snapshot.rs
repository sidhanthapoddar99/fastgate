//! Records file contents before and after a check to catch edits during the run.

use fast_gate_home::regular;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::Metadata;
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Identity {
    device: u64,
    inode: u64,
    size: u64,
    modified: (i64, i64),
    changed: (i64, i64),
    mode: u32,
}

impl From<&Metadata> for Identity {
    fn from(meta: &Metadata) -> Self {
        Self {
            device: meta.dev(),
            inode: meta.ino(),
            size: meta.size(),
            modified: (meta.mtime(), meta.mtime_nsec()),
            changed: (meta.ctime(), meta.ctime_nsec()),
            mode: meta.mode(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Stamp {
    identity: Identity,
    digest: [u8; 32],
}

/// Each known path, with absence recorded for optional config files.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Snapshot(BTreeMap<String, Option<Stamp>>);

impl Snapshot {
    pub fn take<'a>(
        root: &Path,
        paths: impl IntoIterator<Item = &'a String>,
    ) -> Result<Self, String> {
        paths
            .into_iter()
            .map(|path| {
                stamp(root, Path::new(path))
                    .map(|stamp| (path.clone(), stamp))
                    .map_err(|e| format!("`{path}` could not be read: {e}"))
            })
            .collect::<Result<_, _>>()
            .map(Self)
    }

    /// Adds newly discovered files without resetting the observation of any earlier input.
    pub fn extend(
        &mut self,
        root: &Path,
        paths: impl IntoIterator<Item = String>,
    ) -> Result<(), String> {
        let added: Vec<_> = paths
            .into_iter()
            .filter(|path| !self.0.contains_key(path))
            .collect();
        self.0.extend(Self::take(root, &added)?.0);
        Ok(())
    }

    pub fn paths(&self) -> impl Iterator<Item = &String> {
        self.0.keys()
    }

    pub fn changed_since(&self, earlier: &Snapshot) -> Vec<&str> {
        self.0
            .iter()
            .filter(|(p, d)| earlier.0.get(*p) != Some(d))
            .map(|(p, _)| p.as_str())
            .collect()
    }
}

fn stamp(root: &Path, path: &Path) -> io::Result<Option<Stamp>> {
    let full = root.join(path);
    let listed = match full.strip_prefix(root) {
        Ok(relative) => fast_gate_findings::input::metadata(root, relative)?,
        Err(_) => outside_config(&full)?,
    };
    let Some(listed) = listed else {
        return Ok(None);
    };
    let identity = Identity::from(&listed);
    let mut file = regular::open(&full).map_err(refused)?.ok_or_else(changed)?;
    if Identity::from(&file.metadata()?) != identity {
        return Err(changed());
    }
    let digest = digest(&mut file)?;
    if Identity::from(&file.metadata()?) != identity {
        return Err(changed());
    }
    Ok(Some(Stamp { identity, digest }))
}

fn outside_config(path: &Path) -> io::Result<Option<Metadata>> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn digest(reader: &mut impl Read) -> io::Result<[u8; 32]> {
    let mut digest = Sha256::new();
    let mut buf = [0; 16 * 1024];
    loop {
        let bytes = reader.read(&mut buf)?;
        if bytes == 0 {
            return Ok(digest.finalize().into());
        }
        digest.update(&buf[..bytes]);
    }
}

fn refused(e: regular::Refused) -> io::Error {
    match e {
        regular::Refused::Failed(e) => e,
        _ => io::Error::other("expected a regular file"),
    }
}

fn changed() -> io::Error {
    io::Error::other("the file changed while recording it")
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
