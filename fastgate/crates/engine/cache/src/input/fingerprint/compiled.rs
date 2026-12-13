//! Direct content, folder-tree, and symlink-chain fingerprints for undeclared compiled and
//! build-script inputs.

mod dir;

pub use dir::WatchedEntry;
pub(super) use dir::capture_compiled_dir;
pub(crate) use dir::read_dir;

use super::{Memo, Revision, Snapshot, owner};
use fastgate_base::fs::file::is_absent;
use sha2::{Digest, Sha256};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, ErrorKind, Read};
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;

const MAX_SYMLINK_HOPS: usize = 40;

/// Result of walking a compiled input path component by component without trusting `canonicalize`
/// alone: the resolved destination plus every symlink hop traversed along the way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedCompiled {
    pub path: PathBuf,
    pub links: Vec<(PathBuf, OsString)>,
}

fn snapshot(digest: [u8; 32], memo: Option<Memo>) -> Snapshot {
    Snapshot {
        digest,
        revision: None,
        memo,
    }
}

pub(in crate::input) fn compiled_link_digest(target: &OsStr) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(b"compiled-link\0");
    let bytes = target.as_encoded_bytes();
    hash.update((bytes.len() as u64).to_le_bytes());
    hash.update(bytes);
    hash.finalize().into()
}

/// The file at `path` as one look finds it: the hash of its bytes, or `None` when nothing is there.
pub(in crate::input) fn read_file(
    path: &Path,
    now: SystemTime,
) -> io::Result<(Option<[u8; 32]>, Option<Memo>)> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(why) if is_absent(&why) => return Ok((None, None)),
        Err(why) => return Err(why),
    };
    // Taken before the bytes are read, so a later change never matches it.
    let memo = file_memo(path, &meta, now)?;
    let bytes = hash_regular_file(path)?;
    Ok((Some(bytes), memo))
}

/// A quiet file's memo, which vouches for its bytes while the file keeps it.
fn file_memo(path: &Path, meta: &fs::Metadata, now: SystemTime) -> io::Result<Option<Memo>> {
    let revision = Revision::from_path(path, meta)?;
    Ok((meta.is_file() && revision.quiet_at(now)).then(|| Memo {
        revision,
        owner: owner(meta),
        alias: None,
    }))
}

/// Hashes a regular file's raw bytes, never through a link at its last name.
fn hash_regular_file(path: &Path) -> io::Result<[u8; 32]> {
    let mut file = fastgate_base::fs::regular::open(path)
        .map_err(|_| io::Error::other("it is not a readable regular file"))?
        .ok_or(ErrorKind::NotFound)?;
    let mut hash = Sha256::new();
    let mut buf = [0u8; 32 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    Ok(hash.finalize().into())
}

/// The digest of a compiled file's bytes, or of its absence.
pub(in crate::input) fn file_digest(bytes: Option<&[u8; 32]>) -> [u8; 32] {
    let Some(bytes) = bytes else {
        return Sha256::digest(b"compiled-absent\0").into();
    };
    let mut hash = Sha256::new();
    hash.update(b"compiled-file\0");
    hash.update(bytes);
    hash.finalize().into()
}

/// Re-checks a compiled or build-script file by its bytes, or by `hint` while the file keeps the
/// memo. A private path such as `.git/HEAD` may be stamped too, because only its hash is kept.
pub(super) fn capture_compiled_bytes(
    path: &Path,
    hint: Option<(&Memo, [u8; 32])>,
    now: SystemTime,
) -> io::Result<Snapshot> {
    if !path.is_absolute() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    if let Some((memo, digest)) = hint
        && let Ok(meta) = fs::symlink_metadata(path)
        && file_memo(path, &meta, now)?.as_ref() == Some(memo)
    {
        return Ok(snapshot(digest, Some(memo.clone())));
    }
    let (bytes, memo) = read_file(path, now)?;
    Ok(snapshot(file_digest(bytes.as_ref()), memo))
}

/// Re-checks one symlink hop recorded on the way to a compiled file or folder.
pub(super) fn capture_compiled_link(path: &Path) -> io::Result<Snapshot> {
    if !path.is_absolute() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let meta = fs::symlink_metadata(path)?;
    if !meta.file_type().is_symlink() {
        return Err(io::Error::other("compiled link is no longer a symlink"));
    }
    let target = fs::read_link(path)?;
    Ok(snapshot(compiled_link_digest(target.as_os_str()), None))
}

/// Walks `path` component by component, recording every symlink hop `(link_path, target_text)`.
/// A chain that loops, or a link in the checkout `root` that leads out of it, is an `Err` whose
/// reason says so, because another checkout's copy of that link names other files. A link outside
/// the checkout, such as `/lib`, is one more hop.
pub fn resolve_compiled_links(root: &Path, path: &Path) -> Result<ResolvedCompiled, String> {
    let canon_root = fastgate_base::path::canonical(root).unwrap_or_else(|_| root.to_path_buf());
    // The checkout's own folder has no link that counts, so a walk into it starts there.
    let enter = |path: &Path| {
        let below = |dir| path.strip_prefix(dir).ok();
        match below(canon_root.as_path()).or_else(|| below(root)) {
            Some(rest) => (canon_root.clone(), rest.to_path_buf()),
            None => (PathBuf::new(), path.to_path_buf()),
        }
    };
    let (mut cur, mut rest) = enter(path);
    let mut links = Vec::new();
    let mut saw_link = false;
    let leaves = |saw_link: bool, cur: &Path| {
        if saw_link && !cur.starts_with(&canon_root) {
            return Err(format!(
                "symlink chain for compiled input {} leaves the checkout",
                path.display()
            ));
        }
        Ok(())
    };

    loop {
        let mut parts = rest.components();
        let Some(part) = parts.next() else {
            break;
        };
        let after = parts.as_path().to_path_buf();
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                cur.pop();
            }
            _ => cur.push(part),
        }
        let is_name = matches!(part, Component::Normal(_));
        rest = after;
        if !is_name {
            continue;
        }
        let is_link = match fs::symlink_metadata(&cur) {
            Ok(meta) => meta.is_symlink(),
            Err(why) if is_absent(&why) => false,
            Err(why) => {
                return Err(format!(
                    "could not inspect compiled input path {} ({why})",
                    cur.display()
                ));
            }
        };
        if !is_link {
            leaves(saw_link, &cur)?;
            continue;
        }
        if links.len() == MAX_SYMLINK_HOPS {
            return Err(format!(
                "symlink loop while resolving compiled input {}",
                path.display()
            ));
        }
        let target = fs::read_link(&cur)
            .map_err(|why| format!("could not read symlink {} ({why})", cur.display()))?;
        links.push((cur.clone(), target.clone().into_os_string()));
        saw_link |= cur.starts_with(&canon_root);
        if target.is_absolute() {
            let (base, below) = enter(&target);
            cur = base;
            rest = below.join(rest);
        } else {
            cur.pop();
            rest = target.join(rest);
        }
    }

    leaves(saw_link, &cur)?;
    Ok(ResolvedCompiled { path: cur, links })
}

#[cfg(test)]
mod tests;
