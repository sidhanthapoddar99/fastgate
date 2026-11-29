//! Each file's findings, kept under the home's `cache/<project>/lint/` and shared by every worktree
//! of the project. An entry's key holds everything the findings depend on for a tool whose rules
//! read one file at a time: the file's path and content, the tool, its version, the arguments, and
//! every config file the tool reads. A change to any of them is a new key, so an entry is never
//! stale; it is only unused. A damaged entry is never trusted: the file is checked again.

use crate::finding::Finding;
use fast_gate_diag::{Diagnostic, codes::lint as code};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// The format of an entry. A new format is a new folder, so an older fast-gate never misreads one.
const FORMAT: &str = "v1";

/// The cache folder of one project.
#[derive(Debug, Clone)]
pub struct Cache {
    dir: PathBuf,
}

/// What every file's key in one unit shares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitKey(String);

#[derive(Serialize, Deserialize)]
struct Entry {
    findings: Vec<Finding>,
}

impl Cache {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir: dir.join(FORMAT),
        }
    }

    /// The findings kept for `key`, or `None` when there is no entry or it cannot be read.
    pub fn get(&self, key: &str) -> Option<Vec<Finding>> {
        let bytes = std::fs::read(self.path(key)).ok()?;
        serde_json::from_slice::<Entry>(&bytes)
            .ok()
            .map(|e| e.findings)
    }

    /// Keeps `findings` for `key`. A failed write is a warning: the next run checks the file again.
    pub fn put(&self, key: &str, findings: &[Finding]) -> fast_gate_diag::Result<()> {
        let path = self.path(key);
        let bytes = serde_json::to_vec(&Entry {
            findings: findings.to_vec(),
        })
        .map_err(|e| warning(&path, &e.to_string()))?;
        let parent = path.parent().unwrap_or(&self.dir);
        std::fs::create_dir_all(parent).map_err(|e| warning(parent, &e.to_string()))?;
        // Renamed into place, so a reader never sees part of an entry. Not flushed to disk: an
        // entry lost in a power cut is only a miss, and a flush per file would make a cold run of
        // thousands of files wait on the disk.
        let mut temp = tempfile::Builder::new()
            .prefix(&fast_gate_home::atomic::temp_prefix())
            .tempfile_in(parent)
            .map_err(|e| warning(parent, &e.to_string()))?;
        std::io::Write::write_all(&mut temp, &bytes).map_err(|e| warning(&path, &e.to_string()))?;
        temp.persist(&path)
            .map(|_| ())
            .map_err(|e| warning(&path, &e.error.to_string()))
    }

    fn path(&self, key: &str) -> PathBuf {
        self.dir.join(&key[..2]).join(&key[2..])
    }
}

fn warning(path: &Path, cause: &str) -> Box<Diagnostic> {
    Box::new(Diagnostic::warning(
        &code::CACHE,
        format!(
            "a lint result could not be kept in {}: {cause}",
            path.display()
        ),
    ))
}

/// Builds a key from labelled parts, each length-prefixed so two parts never run together.
#[derive(Default)]
pub struct KeyBuilder(Sha256);

impl KeyBuilder {
    pub fn part(mut self, label: &str, bytes: &[u8]) -> Self {
        for piece in [label.as_bytes(), bytes] {
            self.0.update((piece.len() as u64).to_le_bytes());
            self.0.update(piece);
        }
        self
    }

    pub fn finish(self) -> String {
        hex(&self.0.finalize())
    }
}

impl UnitKey {
    /// The shared part of a unit's keys. `config` holds each config file's project path and
    /// content, or `None` for a file that could not be read.
    pub fn new(
        tool: &str,
        version: &str,
        arguments: &[String],
        config: &[(String, Option<Vec<u8>>)],
    ) -> Option<Self> {
        let mut b = KeyBuilder::default()
            .part("format", FORMAT.as_bytes())
            .part("tool", tool.as_bytes())
            .part("version", version.as_bytes());
        for a in arguments {
            b = b.part("arg", a.as_bytes());
        }
        for (path, content) in config {
            b = b
                .part("config", path.as_bytes())
                .part("content", content.as_deref()?);
        }
        Some(Self(b.finish()))
    }

    /// One file's key: the unit's, the file's project path and its content.
    pub fn file(&self, path: &str, content: &[u8]) -> String {
        KeyBuilder::default()
            .part("unit", self.0.as_bytes())
            .part("path", path.as_bytes())
            .part("content", content)
            .finish()
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::finding::Level;

    fn key(version: &str, config: &[u8]) -> UnitKey {
        UnitKey::new(
            "ruff",
            version,
            &["check".into()],
            &[("pyproject.toml".into(), Some(config.to_vec()))],
        )
        .expect("key")
    }

    #[test]
    fn every_input_changes_the_key() {
        let base = key("1", b"a").file("x.py", b"print()");
        assert_eq!(base, key("1", b"a").file("x.py", b"print()"));
        assert_ne!(base, key("2", b"a").file("x.py", b"print()"));
        assert_ne!(base, key("1", b"b").file("x.py", b"print()"));
        assert_ne!(base, key("1", b"a").file("y.py", b"print()"));
        assert_ne!(base, key("1", b"a").file("x.py", b"print(1)"));
        let moved = UnitKey::new(
            "ruff",
            "1",
            &["check".into()],
            &[("apps/pyproject.toml".into(), Some(b"a".to_vec()))],
        );
        assert_ne!(base, moved.expect("key").file("x.py", b"print()"));
    }

    #[test]
    fn an_unreadable_config_gives_no_key() {
        assert!(UnitKey::new("ruff", "1", &[], &[("p".into(), None)]).is_none());
    }

    #[test]
    fn an_entry_round_trips_and_a_damaged_one_is_a_miss() {
        let dir = tempfile::tempdir().expect("temp");
        let cache = Cache::new(dir.path().to_path_buf());
        let k = key("1", b"a").file("x.py", b"");
        assert_eq!(cache.get(&k), None);
        let found = vec![Finding::new(Level::Error, "m")];
        cache.put(&k, &found).expect("put");
        assert_eq!(cache.get(&k), Some(found));
        std::fs::write(cache.path(&k), b"{not json").expect("damage");
        assert_eq!(cache.get(&k), None);
    }
}
