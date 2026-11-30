use rustix::io::{Errno, Result};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

/// Bytes supplied by the already-authorized snapshot capture for one allowlisted path.
pub enum Source<'a> {
    File { bytes: &'a [u8], executable: bool },
    Symlink(&'a Path),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum Entry {
    Directory,
    File {
        digest: [u8; 32],
        size: u64,
        mode: u32,
    },
    Symlink(PathBuf),
}

#[derive(Clone)]
pub struct MirrorManifest {
    pub(super) entries: BTreeMap<PathBuf, Entry>,
}

impl MirrorManifest {
    pub(super) fn empty() -> Self {
        Self {
            entries: BTreeMap::new(),
        }
    }

    /// Digest the logical names, kinds, defined modes, link targets and regular content. It is
    /// independent of the device, inode, generation and incidental filesystem timestamps.
    pub fn digest(&self) -> [u8; 32] {
        let mut digest = Sha256::new();
        digest.update(b"fast-gate-mirror-manifest-v1\0");
        for (path, entry) in &self.entries {
            field(&mut digest, path.as_os_str().as_bytes());
            match entry {
                Entry::Directory => digest.update([0]),
                Entry::File {
                    digest: file,
                    size,
                    mode,
                } => {
                    digest.update([1]);
                    digest.update(size.to_be_bytes());
                    digest.update(mode.to_be_bytes());
                    digest.update(file);
                }
                Entry::Symlink(target) => {
                    digest.update([2]);
                    field(&mut digest, target.as_os_str().as_bytes());
                }
            }
        }
        digest.finalize().into()
    }
}

fn field(digest: &mut Sha256, bytes: &[u8]) {
    digest.update((bytes.len() as u64).to_be_bytes());
    digest.update(bytes);
}

/// An exact allowlist of tracked files and already-declared extras. The capture caller must
/// resolve provenance and provider semantics before passing bytes here.
pub struct Snapshot<'a> {
    manifest: MirrorManifest,
    pub(super) files: BTreeMap<PathBuf, &'a [u8]>,
}

impl<'a> Snapshot<'a> {
    pub fn new(sources: impl IntoIterator<Item = (PathBuf, Source<'a>)>) -> Result<Self> {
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
                    _ => return Err(Errno::INVAL),
                }
            }
            let entry = match source {
                Source::File { bytes, executable } => {
                    files.insert(path.clone(), bytes);
                    Entry::File {
                        digest: Sha256::digest(bytes).into(),
                        size: bytes.len() as u64,
                        mode: if executable { 0o755 } else { 0o644 },
                    }
                }
                Source::Symlink(target) => {
                    if target.is_absolute() || target.as_os_str().is_empty() {
                        return Err(Errno::INVAL);
                    }
                    Entry::Symlink(target.to_path_buf())
                }
            };
            if entries.insert(path, entry).is_some() {
                return Err(Errno::INVAL);
            }
        }
        Ok(Self {
            manifest: MirrorManifest { entries },
            files,
        })
    }

    pub fn manifest(&self) -> &MirrorManifest {
        &self.manifest
    }
}

pub(super) fn validate_path(path: &Path) -> Result<()> {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        let Component::Normal(name) = component else {
            return Err(Errno::INVAL);
        };
        let bytes = name.as_bytes();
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
