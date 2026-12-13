//! One hash for a watched folder: every path below it with its kind and its bytes, files that Git
//! ignores and empty folders too, because a build script may read names as well as contents.

use super::{Memo, Revision, Snapshot, hash_regular_file, owner, resolve_compiled_links};
use fastgate_base::fs::file::{self, FileId, is_absent};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const MAX_FILES: usize = 10_000;

/// One path below a watched folder, in the words a build record uses for it: a link to a file is
/// the file it reaches, and any other link is its target's text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WatchedEntry {
    Dir,
    File([u8; 32]),
    Link(String),
}

/// What one look at a watched folder finds.
pub(crate) struct WatchedFolder {
    pub(crate) digest: [u8; 32],
    /// Present when every entry was quiet: the state of the tree that vouches for its bytes.
    pub(crate) memo: Option<Memo>,
    /// Each path below the folder.
    pub(crate) entries: BTreeMap<PathBuf, WatchedEntry>,
}

/// Hashes the folder at `path` and lists what it holds.
pub(crate) fn read_dir(root: &Path, path: &Path, now: SystemTime) -> Result<WatchedFolder, String> {
    walk(root, path, now, true)
}

/// Looks at every entry below `path`, and hashes the files' bytes when `bytes` is set. Without
/// them only the memo of the result means anything.
fn walk(root: &Path, path: &Path, now: SystemTime, bytes: bool) -> Result<WatchedFolder, String> {
    let meta = fs::symlink_metadata(path).map_err(|why| unreadable(path, &why))?;
    if !meta.is_dir() {
        return Err(format!("{} is no longer a folder", path.display()));
    }
    let revision = Revision::from_path(path, &meta).map_err(|why| unreadable(path, &why))?;
    let root = fastgate_base::path::canonical(root).unwrap_or_else(|_| root.to_path_buf());
    let mut walk = Walk {
        root: &root,
        watched: path,
        now,
        bytes,
        ancestors: Vec::new(),
        files: 0,
        quiet: revision.quiet_at(now),
        hash: Sha256::new(),
        stats: Sha256::new(),
        entries: BTreeMap::new(),
    };
    walk.hash.update(b"compiled-dir\0");
    walk.folder(path, &meta, Path::new(""))?;
    let stats = walk.stats.finalize().into();
    Ok(WatchedFolder {
        digest: walk.hash.finalize().into(),
        memo: walk.quiet.then(|| Memo {
            revision,
            owner: owner(&meta),
            alias: Some(stats),
        }),
        entries: walk.entries,
    })
}

/// Re-checks a watched folder by its bytes, or by `hint` while every entry keeps the memo.
pub(in crate::input::fingerprint) fn capture_compiled_dir(
    root: &Path,
    path: &Path,
    hint: Option<(&Memo, [u8; 32])>,
    now: SystemTime,
) -> io::Result<Snapshot> {
    if let Some((memo, digest)) = hint {
        let look = walk(root, path, now, false).map_err(io::Error::other)?;
        if look.memo.as_ref() == Some(memo) {
            return Ok(Snapshot {
                digest,
                revision: None,
                memo: look.memo,
            });
        }
    }
    let look = read_dir(root, path, now).map_err(io::Error::other)?;
    Ok(Snapshot {
        digest: look.digest,
        revision: None,
        memo: look.memo,
    })
}

struct Walk<'a> {
    root: &'a Path,
    watched: &'a Path,
    now: SystemTime,
    bytes: bool,
    ancestors: Vec<FileId>,
    files: usize,
    quiet: bool,
    hash: Sha256,
    /// Every name and link text below the folder with the kernel's revision of each entry.
    stats: Sha256,
    entries: BTreeMap<PathBuf, WatchedEntry>,
}

impl Walk<'_> {
    fn folder(&mut self, dir: &Path, meta: &fs::Metadata, name: &Path) -> Result<(), String> {
        let id = file::id_with_metadata(dir, meta).map_err(|why| unreadable(dir, &why))?;
        // A link back to a folder above it. Its text is recorded, and the files behind it are.
        if self.ancestors.contains(&id) {
            return Ok(());
        }
        let mut children = fs::read_dir(dir)
            .and_then(|read| {
                read.map(|child| child.map(|child| child.file_name()))
                    .collect::<io::Result<Vec<_>>>()
            })
            .map_err(|why| unreadable(dir, &why))?;
        children.sort();
        self.ancestors.push(id);
        for child in children {
            self.child(&dir.join(&child), name.join(&child))?;
        }
        self.ancestors.pop();
        Ok(())
    }

    fn child(&mut self, path: &Path, name: PathBuf) -> Result<(), String> {
        let meta = fs::symlink_metadata(path).map_err(|why| unreadable(path, &why))?;
        self.look(path, &meta)?;
        if name.file_name().is_some_and(|child| child == ".git") {
            if meta.is_dir() {
                return Err(format!(
                    "watched folder {} holds a Git directory, which any Git command may change",
                    self.watched.display()
                ));
            }
            // A submodule's pointer to its Git directory. No build reads it.
            return Ok(());
        }
        if meta.is_symlink() {
            self.link(path, name)
        } else {
            self.target(path, &meta, name)
        }
    }

    /// A file or a folder, itself or behind a link.
    fn target(&mut self, path: &Path, meta: &fs::Metadata, name: PathBuf) -> Result<(), String> {
        if meta.is_dir() {
            self.feed(b"D", name.as_os_str().as_encoded_bytes());
            self.entries
                .entry(name.clone())
                .or_insert(WatchedEntry::Dir);
            return self.folder(path, meta, &name);
        }
        if !meta.is_file() {
            return Err(format!(
                "watched folder {} contains {}, which is not a regular file",
                self.watched.display(),
                name.display()
            ));
        }
        self.files += 1;
        if self.files > MAX_FILES {
            return Err(format!(
                "watched folder {} holds more than {MAX_FILES} files",
                self.watched.display()
            ));
        }
        self.feed(b"F", name.as_os_str().as_encoded_bytes());
        if !self.bytes {
            return Ok(());
        }
        let bytes = hash_regular_file(path).map_err(|why| unreadable(path, &why))?;
        self.hash.update(bytes);
        self.entries.insert(name, WatchedEntry::File(bytes));
        Ok(())
    }

    fn link(&mut self, path: &Path, name: PathBuf) -> Result<(), String> {
        let text = fs::read_link(path).map_err(|why| unreadable(path, &why))?;
        self.feed(b"L", name.as_os_str().as_encoded_bytes());
        self.feed(b"T", text.as_os_str().as_encoded_bytes());
        let text = text.to_string_lossy().into_owned();
        self.entries.insert(name.clone(), WatchedEntry::Link(text));
        let resolved = resolve_compiled_links(self.root, path)?;
        for (hop, text) in &resolved.links {
            let hop = hop.strip_prefix(self.root).unwrap_or(hop);
            self.feed(b"H", hop.as_os_str().as_encoded_bytes());
            self.feed(b"T", text.as_encoded_bytes());
        }
        match fs::symlink_metadata(&resolved.path) {
            Ok(meta) => {
                self.look(&resolved.path, &meta)?;
                self.target(&resolved.path, &meta, name)
            }
            Err(why) if is_absent(&why) => Ok(()),
            Err(why) => Err(unreadable(&resolved.path, &why)),
        }
    }

    /// Takes the entry's revision before anything below it is read.
    fn look(&mut self, path: &Path, meta: &fs::Metadata) -> Result<(), String> {
        let revision = Revision::from_path(path, meta).map_err(|why| unreadable(path, &why))?;
        self.quiet &= revision.quiet_at(self.now);
        revision.feed_verdict_state(&mut self.stats);
        Ok(())
    }

    fn feed(&mut self, tag: &[u8; 1], text: &[u8]) {
        for hash in [&mut self.hash, &mut self.stats] {
            hash.update(tag);
            hash.update((text.len() as u64).to_le_bytes());
            hash.update(text);
        }
    }
}

fn unreadable(path: &Path, why: &io::Error) -> String {
    format!("{} could not be read ({why})", path.display())
}
