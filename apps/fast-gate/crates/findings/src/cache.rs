//! Findings kept under an owner's folder of the home's `cache/<project>/`, shared by every worktree
//! of the project, under a [`Digest`] of what they were computed from.
//!
//! An entry is as good as its key: the caller builds the key from every input the findings depend
//! on, and an input left out of the key can serve a stale answer, so a caller that cannot name all
//! of them keeps nothing. The cache itself only stores and loads: each folder below the owner's is
//! made and checked as the home makes its own, never through a link, and an entry is read as a
//! bounded regular file, so a link, a pipe or a huge file there is a miss, never followed, waited on
//! or loaded. A damaged entry is a miss too. Nothing prunes entries yet; an unused one only takes
//! space.

use crate::finding::Finding;
use fast_gate_diag::{Diagnostic, codes::lint as code};
use fast_gate_home::regular;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::path::{Path, PathBuf};

/// The format of an entry. A new format is a new folder, so an older fast-gate never misreads one.
const FORMAT: &str = "v1";

/// The longest entry read back; a longer file is not one fast-gate wrote.
const MAX_ENTRY: usize = 16 * 1024 * 1024;

/// One owner's cache folder for one project.
#[derive(Debug, Clone)]
pub struct Cache {
    dir: PathBuf,
}

/// A SHA-256 digest as 64 lowercase hex digits: the only key an entry is stored under.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Digest(String);

#[derive(Serialize, Deserialize)]
struct Entry {
    findings: Vec<Finding>,
}

impl Digest {
    /// `text` as a digest, or `None` when it is not 64 lowercase hex digits.
    pub fn parse(text: &str) -> Option<Self> {
        let hex = text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        hex.then(|| Self(text.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for Digest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl Cache {
    /// The cache in `dir`, an owner's folder the home made, such as `cache/<project>/lint`.
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// The findings kept for `key`, or `None` when there is no usable entry.
    pub fn get(&self, key: &Digest) -> Option<Vec<Finding>> {
        let bytes = regular::read(&self.path(key), MAX_ENTRY).ok()??;
        serde_json::from_slice::<Entry>(&bytes)
            .ok()
            .map(|e| e.findings)
    }

    /// Keeps `findings` for `key`. A failed write is a warning: the next run checks again.
    pub fn put(&self, key: &Digest, findings: &[Finding]) -> fast_gate_diag::Result<()> {
        let path = self.path(key);
        let entry = Entry {
            findings: findings.to_vec(),
        };
        let bytes = serde_json::to_vec(&entry).map_err(|e| warning(&path, &e.to_string()))?;
        let shard = self.folders(key)?;
        // Renamed into place, so a reader never sees part of an entry. Not flushed to disk: an
        // entry lost in a power cut is only a miss, and a flush per entry would make a cold run
        // wait on the disk.
        let mut temp = tempfile::Builder::new()
            .prefix(&fast_gate_home::atomic::temp_prefix())
            .tempfile_in(&shard)
            .map_err(|e| warning(&shard, &e.to_string()))?;
        std::io::Write::write_all(&mut temp, &bytes).map_err(|e| warning(&path, &e.to_string()))?;
        temp.persist(&path)
            .map(|_| ())
            .map_err(|e| warning(&path, &e.error.to_string()))
    }

    /// The format folder and the key's shard folder, each made or checked as the home does.
    fn folders(&self, key: &Digest) -> fast_gate_diag::Result<PathBuf> {
        let format = self.dir.join(FORMAT);
        let shard = format.join(&key.0[..2]);
        for dir in [&format, &shard] {
            let _ = fast_gate_home::entry_dir(dir).map_err(|d| warning(dir, &d.cause))?;
        }
        Ok(shard)
    }

    fn path(&self, key: &Digest) -> PathBuf {
        self.dir.join(FORMAT).join(&key.0[..2]).join(&key.0[2..])
    }
}

fn warning(path: &Path, cause: &str) -> Box<Diagnostic> {
    Box::new(Diagnostic::warning(
        &code::CACHE,
        format!("a result could not be kept in {}: {cause}", path.display()),
    ))
}

/// Builds a digest from labelled parts, each length-prefixed so two parts never run together.
#[derive(Default, Clone)]
pub struct KeyBuilder(Sha256);

impl KeyBuilder {
    pub fn part(mut self, label: &str, bytes: &[u8]) -> Self {
        for piece in [label.as_bytes(), bytes] {
            self.0.update((piece.len() as u64).to_le_bytes());
            self.0.update(piece);
        }
        self
    }

    pub fn finish(self) -> Digest {
        Digest(
            self.0
                .finalize()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect(),
        )
    }
}

/// The digest of `bytes` alone.
pub fn digest(bytes: &[u8]) -> Digest {
    KeyBuilder::default().part("bytes", bytes).finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::finding::Level;

    fn key(parts: &[(&str, &[u8])]) -> Digest {
        parts
            .iter()
            .fold(KeyBuilder::default(), |b, (l, v)| b.part(l, v))
            .finish()
    }

    #[test]
    fn parts_never_run_together() {
        assert_ne!(key(&[("a", b"bc")]), key(&[("ab", b"c")]));
        assert_ne!(key(&[("a", b"b"), ("c", b"")]), key(&[("a", b"bc")]));
        assert_eq!(key(&[("a", b"b")]), key(&[("a", b"b")]));
        assert!(Digest::parse(key(&[]).as_str()).is_some());
        assert!(Digest::parse("ab").is_none() && Digest::parse(&"G".repeat(64)).is_none());
    }

    #[test]
    fn an_entry_round_trips_and_a_damaged_one_is_a_miss() {
        let dir = tempfile::tempdir().expect("temp");
        let cache = Cache::new(dir.path().to_path_buf());
        let k = key(&[("x", b"")]);
        assert_eq!(cache.get(&k), None);
        let found = vec![Finding::new(Level::Error, "m")];
        cache.put(&k, &found).expect("put");
        assert_eq!(cache.get(&k), Some(found));
        std::fs::write(cache.path(&k), b"{not json").expect("damage");
        assert_eq!(cache.get(&k), None);
    }
}
