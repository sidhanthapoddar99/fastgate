//! File and directory stamping and verification for shared Go `go list` proofs.

use fastgate_base::fs::inspect::Identity;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Files modified or status-changed within this window also carry a SHA-256 content digest.
const RACY_SECS: i64 = 2;
/// Largest racy file we hash directly; a larger freshly-edited file refuses sharing.
const MAX_RACY_HASH_BYTES: u64 = 8 << 20;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) enum FileStamp {
    Plain {
        identity: Identity,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hash: Option<String>,
    },
    Symlink {
        link: Identity,
        target: PathBuf,
        target_id: Identity,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hash: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum DirKind {
    /// A directory checked for every direct non-directory entry (tracked, untracked or ignored).
    Package,
    /// A vendored directory checked for every direct non-directory entry and every child dir.
    Vendor,
    /// A non-package directory checked for direct `.go`/`go.mod` entries and child directories.
    Search,
    /// A directory checked for exact typed direct entry names (embed subtrees and `vendor`).
    FolderOnly,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DirStamp {
    pub(super) path: PathBuf,
    pub(super) kind: DirKind,
    pub(super) identity: Option<Identity>,
    pub(super) child_dirs: Option<Vec<String>>,
    pub(super) files: Vec<(String, FileStamp)>,
}

pub(super) fn skip_go_dir(name: &str) -> bool {
    name.starts_with('.') || name.starts_with('_') || name == "testdata" || name == "vendor"
}

pub(super) fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// Encodes one direct directory entry for `DirKind::FolderOnly`, distinguishing directories from
/// files and refusing symlinked directories.
pub(super) fn folder_tag(
    meta: &std::fs::Metadata,
    entry_path: &Path,
    name: &str,
) -> Option<String> {
    if meta.file_type().is_symlink() {
        if std::fs::metadata(entry_path).is_ok_and(|target| target.is_dir()) {
            return None;
        }
        return Some(format!("l/{name}"));
    }
    if meta.is_dir() {
        Some(format!("d/{name}"))
    } else {
        Some(format!("f/{name}"))
    }
}

fn is_racy(identity: &Identity, now_secs: i64) -> bool {
    let cutoff = now_secs.saturating_sub(RACY_SECS);
    identity.modified().0 >= cutoff || identity.changed().is_some_and(|c| c.0 >= cutoff)
}

fn hash_file_bounded(path: &Path) -> Option<String> {
    let mut file = std::fs::File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_RACY_HASH_BYTES {
        return None;
    }
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 8192];
    let mut total = 0u64;
    loop {
        let n = file.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > MAX_RACY_HASH_BYTES {
            return None;
        }
        hasher.update(&buf[..n]);
    }
    Some(fastgate_base::hex::encode(hasher.finalize()))
}

pub(super) fn stamp_file_opt(
    path: &Path,
    now_secs: i64,
    force_hash: Option<bool>,
) -> Option<Option<FileStamp>> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(why) if why.kind() == ErrorKind::NotFound => return Some(None),
        Err(_) => return None,
    };
    Some(Some(stamp_entry(path, &meta, now_secs, force_hash)?))
}

pub(super) fn stamp_entry(
    path: &Path,
    meta: &std::fs::Metadata,
    now_secs: i64,
    force_hash: Option<bool>,
) -> Option<FileStamp> {
    if meta.file_type().is_symlink() {
        let link = Identity::from_path(path, meta).ok()?;
        let target = fastgate_base::path::canonical(path).ok()?;
        let target_meta = std::fs::metadata(&target).ok()?;
        if !target_meta.is_file() {
            return None;
        }
        let target_id = Identity::from_path(&target, &target_meta).ok()?;
        let want_hash = force_hash.unwrap_or_else(|| is_racy(&target_id, now_secs));
        let hash = if want_hash {
            Some(hash_file_bounded(&target)?)
        } else {
            None
        };
        Some(FileStamp::Symlink {
            link,
            target,
            target_id,
            hash,
        })
    } else if meta.is_file() {
        let identity = Identity::from_path(path, meta).ok()?;
        let want_hash = force_hash.unwrap_or_else(|| is_racy(&identity, now_secs));
        let hash = if want_hash {
            Some(hash_file_bounded(path)?)
        } else {
            None
        };
        Some(FileStamp::Plain { identity, hash })
    } else {
        None
    }
}

fn stamp_has_hash(stamp: &FileStamp) -> bool {
    match stamp {
        FileStamp::Plain { hash, .. } | FileStamp::Symlink { hash, .. } => hash.is_some(),
    }
}

pub(super) fn verify_file_opt(path: &Path, expected: Option<&FileStamp>) -> bool {
    let force_hash = Some(expected.is_some_and(stamp_has_hash));
    stamp_file_opt(path, 0, force_hash)
        .as_ref()
        .map(Option::as_ref)
        == Some(expected)
}

pub(super) fn verify_dir(expected: &DirStamp) -> bool {
    let meta = match std::fs::symlink_metadata(&expected.path) {
        Ok(meta) => meta,
        Err(why) if why.kind() == ErrorKind::NotFound && expected.kind == DirKind::FolderOnly => {
            return expected.identity.is_none()
                && expected.child_dirs.is_none()
                && expected.files.is_empty();
        }
        Err(_) => return false,
    };
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return false;
    }
    if Identity::from_path(&expected.path, &meta).ok() != expected.identity {
        return false;
    }
    let expected_hashes: BTreeMap<&str, bool> = expected
        .files
        .iter()
        .map(|(name, stamp)| (name.as_str(), stamp_has_hash(stamp)))
        .collect();
    let mut child_dirs = expected.child_dirs.as_ref().map(|_| Vec::new());
    let mut files = Vec::new();
    let Ok(entries) = std::fs::read_dir(&expected.path) else {
        return false;
    };
    let in_vendor = expected.kind == DirKind::Vendor;
    for entry in entries {
        let Ok(entry) = entry else {
            return false;
        };
        let Ok(name) = entry.file_name().into_string() else {
            return false;
        };
        let entry_path = entry.path();
        let Ok(entry_meta) = std::fs::symlink_metadata(&entry_path) else {
            return false;
        };
        if expected.kind == DirKind::FolderOnly {
            let Some(tag) = folder_tag(&entry_meta, &entry_path, &name) else {
                return false;
            };
            if let Some(names) = &mut child_dirs {
                names.push(tag);
            }
            continue;
        }
        if entry_meta.is_dir() && !entry_meta.file_type().is_symlink() {
            if let Some(names) = &mut child_dirs
                && (in_vendor || !skip_go_dir(&name))
            {
                names.push(name);
            }
            continue;
        }
        if entry_meta.file_type().is_symlink()
            && std::fs::metadata(&entry_path).is_ok_and(|target| target.is_dir())
        {
            return false;
        }
        let keep = match expected.kind {
            DirKind::Package | DirKind::Vendor => true,
            DirKind::Search => name.ends_with(".go") || name == "go.mod",
            DirKind::FolderOnly => false,
        };
        if keep {
            let force_hash = Some(expected_hashes.get(name.as_str()).copied().unwrap_or(false));
            let Some(stamp) = stamp_entry(&entry_path, &entry_meta, 0, force_hash) else {
                return false;
            };
            files.push((name, stamp));
        }
    }
    if let Some(names) = &mut child_dirs {
        names.sort();
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    child_dirs == expected.child_dirs && files == expected.files
}
