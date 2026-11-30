use fast_gate_diag::{Diagnostic, codes::git::PATH_NOT_UTF8};
use rustix::io::{Errno, Result};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, btree_map::Entry as MapEntry};
use std::path::{Component, Path, PathBuf};

/// Bytes supplied by the already-authorized snapshot capture for one allowlisted path.
pub enum Source<'a> {
    File { bytes: &'a [u8], executable: bool },
    FileMode { bytes: &'a [u8], mode: u32 },
    Symlink(&'a Path),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum Entry {
    Directory,
    DirectoryMode(u16),
    File {
        digest: [u8; 32],
        size: u64,
        mode: u32,
    },
    Symlink(PathBuf),
}

impl Entry {
    pub(super) fn digest(&self) -> [u8; 32] {
        match self {
            Self::Directory => hash(b"directory", &[]),
            Self::DirectoryMode(mode) => hash(b"directory mode", &[&mode.to_be_bytes()]),
            Self::File { digest, size, mode } => {
                hash(b"file", &[&mode.to_be_bytes(), &size.to_be_bytes(), digest])
            }
            Self::Symlink(target) => hash(b"symlink", &[target.as_os_str().as_encoded_bytes()]),
        }
    }
}

#[derive(Clone)]
pub struct MirrorManifest {
    pub(super) entries: BTreeMap<PathBuf, Entry>,
    pub(super) root_mode: Option<u16>,
    digest: [u8; 32],
}

impl MirrorManifest {
    pub(super) fn empty() -> Self {
        Self {
            entries: BTreeMap::new(),
            root_mode: None,
            digest: DigestIndex::default().digest(),
        }
    }

    fn from_entries(entries: BTreeMap<PathBuf, Entry>, root_mode: Option<u16>) -> Result<Self> {
        let mut index = DigestIndex::default();
        if let Some(mode) = root_mode {
            index
                .put(Path::new(""), &Entry::DirectoryMode(mode).digest())
                .map_err(|_| Errno::STALE)?;
        }
        for (path, entry) in &entries {
            index.put(path, &entry.digest()).map_err(|_| Errno::STALE)?;
        }
        Ok(Self {
            entries,
            root_mode,
            digest: index.digest(),
        })
    }

    /// Digest the logical names, kinds, defined modes, link targets and regular content. It is
    /// independent of the device, inode, generation and incidental filesystem timestamps.
    pub fn digest(&self) -> [u8; 32] {
        self.digest
    }
}

/// An exact allowlist of tracked files and already-declared extras. The capture caller must
/// resolve provenance and provider semantics before passing bytes here.
pub struct Snapshot<'a> {
    manifest: MirrorManifest,
    pub(super) files: BTreeMap<PathBuf, &'a [u8]>,
}

impl<'a> Snapshot<'a> {
    pub fn new(
        sources: impl IntoIterator<Item = (PathBuf, Source<'a>)>,
    ) -> fast_gate_diag::Result<Self> {
        let mut entries = BTreeMap::new();
        let mut files = BTreeMap::new();
        for (path, source) in sources {
            validate_path(&path)?;
            for parent in path
                .ancestors()
                .skip(1)
                .filter(|p| !p.as_os_str().is_empty())
            {
                match entries
                    .entry(parent.to_path_buf())
                    .or_insert(Entry::Directory)
                {
                    Entry::Directory => {}
                    _ => return Err(invalid_source_path(&path)),
                }
            }
            let entry = match source {
                Source::File { bytes, executable } => insert_file(
                    &mut files,
                    &path,
                    bytes,
                    if executable { 0o755 } else { 0o644 },
                ),
                Source::FileMode { bytes, mode } if mode & !0o777 == 0 => {
                    insert_file(&mut files, &path, bytes, mode)
                }
                Source::FileMode { .. } => return Err(invalid_source_path(&path)),
                Source::Symlink(target) => {
                    if target.is_absolute() || target.as_os_str().is_empty() {
                        return Err(invalid_source_path(&path));
                    }
                    Entry::Symlink(target.to_path_buf())
                }
            };
            match entries.entry(path) {
                MapEntry::Vacant(slot) => {
                    slot.insert(entry);
                }
                MapEntry::Occupied(slot) => return Err(invalid_source_path(slot.key())),
            }
        }
        Ok(Self {
            manifest: MirrorManifest::from_entries(entries, None).map_err(|error| {
                crate::store::io(Path::new("."), "indexed as a lane source", &error.into())
            })?,
            files,
        })
    }

    pub fn manifest(&self) -> &MirrorManifest {
        &self.manifest
    }

    /// Publish explicit directory permissions while the hidden staging directories
    /// retain their broker-owned modes.
    pub fn with_directory_modes(
        mut self,
        root_mode: u16,
        directories: impl IntoIterator<Item = (PathBuf, u16)>,
    ) -> fast_gate_diag::Result<Self> {
        let mut entries = std::mem::take(&mut self.manifest.entries);
        for (path, mode) in directories {
            match entries.get_mut(&path) {
                Some(entry @ Entry::Directory) if mode & !0o777 == 0 => {
                    *entry = Entry::DirectoryMode(mode);
                }
                _ => return Err(invalid_source_path(&path)),
            }
        }
        if root_mode & !0o777 != 0 {
            return Err(invalid_source_path(Path::new(".")));
        }
        self.manifest = MirrorManifest::from_entries(entries, Some(root_mode)).map_err(|why| {
            crate::store::io(Path::new("."), "indexed with exact modes", &why.into())
        })?;
        Ok(self)
    }
}

fn insert_file<'a>(
    files: &mut BTreeMap<PathBuf, &'a [u8]>,
    path: &Path,
    bytes: &'a [u8],
    mode: u32,
) -> Entry {
    files.insert(path.to_owned(), bytes);
    Entry::File {
        digest: Sha256::digest(bytes).into(),
        size: bytes.len() as u64,
        mode,
    }
}

pub(super) fn require_utf8(path: &Path) -> fast_gate_diag::Result<()> {
    if path.to_str().is_none() {
        return Err(Diagnostic::error(&PATH_NOT_UTF8, format!("{path:?} is not UTF-8")).into());
    }
    Ok(())
}

pub(super) fn validate_path(path: &Path) -> fast_gate_diag::Result<()> {
    require_utf8(path)?;
    validate_normalized(path).map_err(|_| invalid_source_path(path))
}

pub(super) fn invalid_source_path(path: &Path) -> Box<Diagnostic> {
    crate::store::io(path, "admitted as a lane source path", &Errno::INVAL.into())
}

fn validate_normalized(path: &Path) -> Result<()> {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        let Component::Normal(name) = component else {
            return Err(Errno::INVAL);
        };
        let bytes = name.as_encoded_bytes();
        if bytes.contains(&0)
            || matches!(bytes, b".git" | b".cswap" | b".env")
            || (bytes.starts_with(b".env.") && bytes != b".env.template")
        {
            return Err(Errno::INVAL);
        }
        normalized.push(name);
    }
    if normalized.as_os_str().is_empty() || normalized.as_os_str() != path.as_os_str() {
        return Err(Errno::INVAL);
    }
    Ok(())
}
use super::digest::{DigestIndex, hash};

#[cfg(test)]
mod tests;
