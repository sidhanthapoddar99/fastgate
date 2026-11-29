//! Records file contents before and after a check to catch edits during the run.

use fast_gate_findings::input::{Identity, directories};
use fast_gate_home::regular;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::Metadata;
use std::io::{self, Read};
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Stamp {
    identity: Identity,
    digest: [u8; 32],
}

/// Each known path, with absence recorded for optional config files.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Snapshot {
    files: BTreeMap<String, Option<Stamp>>,
    dirs: BTreeMap<String, Option<Identity>>,
}

impl Snapshot {
    pub fn take<'a>(
        root: &Path,
        paths: impl IntoIterator<Item = &'a String>,
    ) -> Result<Self, String> {
        let paths: Vec<_> = paths.into_iter().collect();
        let dirs = directories(root, paths.iter().copied())
            .map_err(|e| format!("project directories could not be recorded: {e}"))?;
        let files = paths
            .into_iter()
            .map(|path| {
                stamp(root, Path::new(path))
                    .map(|stamp| (path.clone(), stamp))
                    .map_err(|e| format!("`{path}` could not be read: {e}"))
            })
            .collect::<Result<_, _>>()?;
        Ok(Self { files, dirs })
    }

    /// Adds newly discovered files without resetting the observation of any earlier input.
    pub fn extend(
        &mut self,
        root: &Path,
        paths: impl IntoIterator<Item = String>,
    ) -> Result<(), String> {
        let added: Vec<_> = paths
            .into_iter()
            .filter(|path| !self.files.contains_key(path))
            .collect();
        let next = Self::take(root, &added)?;
        self.files.extend(next.files);
        for (dir, stamp) in next.dirs {
            self.dirs.entry(dir).or_insert(stamp);
        }
        Ok(())
    }

    pub fn paths(&self) -> impl Iterator<Item = &String> {
        self.files.keys()
    }

    pub fn changed_since(&self, earlier: &Snapshot) -> Vec<&str> {
        let mut changed: Vec<_> = self
            .files
            .iter()
            .filter(|(p, d)| earlier.files.get(*p) != Some(d))
            .map(|(p, _)| p.as_str())
            .collect();
        if changed.is_empty() {
            changed.extend(
                self.dirs
                    .iter()
                    .filter(|(p, d)| earlier.dirs.get(*p) != Some(d))
                    .map(|(p, _)| p.as_str()),
            );
        }
        changed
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
