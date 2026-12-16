//! The project's compiled files that its worktrees share, in fastgate's home.
//!
//! - `objects/<hash>`: each output by the hash of its bytes.
//! - `keys/<key>/<hash>.json`: the records of what one compile read, under its key.
//! - `includes/<hash>.json`, `probes/<hash>.json`: what a file includes, and what a compiler says
//!   of itself, by the hash of what they were read from.
//! - `locks/<key>`: held by the one compile of a key that runs on the machine.
//! - `index`, `index.add`: the hashes of files read before ([`index`]).
//! - beside the store, `<store>.size`: how many bytes it holds (`fastgate_base::fs::size`).
//!
//! An output goes in by a copy-on-write clone where the file system has one, else by a hard link,
//! and comes out as a copy that is checked against its hash, so a tool that edits an object in
//! place, or a power cut, can cost a compile and never give a wrong file.

pub(crate) mod clock;
pub(crate) mod index;

use fastgate_base::fs::{atomic, flock, size};
use index::Hash;
use serde::Serialize;
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The most one project's store takes on disk. Past it the store starts empty.
pub(crate) const MOST_ON_DISK: u64 = 5 << 30;
/// How long a compile waits for another one of the same key before it compiles too.
const WAIT: Duration = Duration::from_secs(300);
const POLL: Duration = Duration::from_millis(10);
const FOLDERS: [&str; 6] = ["objects", "keys", "includes", "probes", "locks", "tmp"];

/// One project's store.
#[derive(Clone, Debug)]
pub(crate) struct Store {
    dir: PathBuf,
}

impl Store {
    pub(crate) fn at(dir: PathBuf) -> Self {
        Self { dir }
    }

    pub(crate) fn dir(&self) -> &Path {
        &self.dir
    }

    /// Makes the store's folders.
    pub(crate) fn make(&self) -> io::Result<()> {
        FOLDERS
            .iter()
            .try_for_each(|name| fs::create_dir_all(self.dir.join(name)))
    }

    /// Folds in the hashes the last builds added, empties the store when it holds `most` bytes or
    /// more, and makes its folders. Its size comes from its count, and from a walk of every file
    /// only when the count is unknown or has reached `most`. Says whether it walked.
    pub(crate) fn settle_within(&self, most: u64) -> io::Result<bool> {
        size::add(&self.dir, index::fold(&self.dir)?);
        let walk = || crate::folder::upkeep::bytes(&self.dir);
        let (bytes, walked) = size::measured(&self.dir, most, &walk)?;
        if bytes >= most {
            let away = self
                .dir
                .with_extension(format!("old.{}", std::process::id()));
            fs::rename(&self.dir, &away)?;
            size::forget(&self.dir);
            fs::remove_dir_all(&away)?;
        }
        self.make()?;
        Ok(walked)
    }

    /// Appends what `index` hashed, for later compiles.
    pub(crate) fn keep_index(&self, index: &index::Index) {
        match index.keep(&self.dir) {
            Ok(bytes) => size::add(&self.dir, i64::try_from(bytes).unwrap_or(i64::MAX)),
            Err(_) => size::forget(&self.dir),
        }
    }

    /// A folder for files that live a moment, on the store's own file system.
    pub(crate) fn tmp(&self) -> PathBuf {
        self.dir.join("tmp")
    }

    fn object(&self, hash: &Hash) -> PathBuf {
        self.dir.join("objects").join(hex(hash))
    }

    /// Keeps the file at `from`, whose bytes have the hash `hash`.
    pub(crate) fn put(&self, from: &Path, hash: &Hash) -> io::Result<()> {
        let to = self.object(hash);
        if to.exists() {
            return Ok(());
        }
        let temp = self.tmp().join(format!("put.{}", unique()));
        let made = clone(from, &temp).or_else(|_| fs::hard_link(from, &temp));
        let made = made.or_else(|_| fs::copy(from, &temp).map(drop));
        let kept = made.and_then(|()| {
            let bytes = fs::metadata(&temp)?.len();
            fs::rename(&temp, &to)?;
            Ok(bytes)
        });
        let bytes = kept.inspect_err(|_| {
            let _ = fs::remove_file(&temp);
        })?;
        size::add(&self.dir, i64::try_from(bytes).unwrap_or(i64::MAX));
        Ok(())
    }

    /// Writes the kept file with the hash `hash` at `to`, as a file of its own. `false` when the
    /// store has no such file, or one whose bytes no longer have that hash, which then goes. The
    /// file gets the permission bits `mode`.
    pub(crate) fn take(&self, hash: &Hash, to: &Path, mode: u32) -> io::Result<bool> {
        let from = self.object(hash);
        let bytes = match fs::read(&from) {
            Err(why) if why.kind() == io::ErrorKind::NotFound => return Ok(false),
            read => read?,
        };
        if <Hash>::from(Sha256::digest(&bytes)) != *hash {
            if fs::remove_file(&from).is_ok() {
                size::add(&self.dir, -i64::try_from(bytes.len()).unwrap_or(i64::MAX));
            }
            return Ok(false);
        }
        let moded = |temp: &Path| fs::set_permissions(temp, fs::Permissions::from_mode(mode));
        super::replace_then(to, &bytes, moded)?;
        Ok(true)
    }

    /// Every record kept under `key`, newest first. One that cannot be read counts as none.
    pub(crate) fn records<T: DeserializeOwned>(&self, key: &Hash) -> Vec<T> {
        let dir = self.dir.join("keys").join(hex(key));
        let entries = fs::read_dir(dir).into_iter().flatten().flatten();
        let mut files: Vec<_> = entries
            .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
            .collect();
        files.sort_by_key(|file| std::cmp::Reverse(file.0));
        let read = |(_, path): (_, PathBuf)| serde_json::from_slice(&fs::read(path).ok()?).ok();
        files.into_iter().filter_map(read).collect()
    }

    /// Keeps `record` under `key`.
    pub(crate) fn record(&self, key: &Hash, record: &impl Serialize) -> io::Result<()> {
        let bytes = serde_json::to_vec(record).map_err(io::Error::other)?;
        let dir = self.dir.join("keys").join(hex(key));
        fs::create_dir_all(&dir)?;
        let path = dir.join(format!("{}.json", hex(&Sha256::digest(&bytes))));
        self.counted(&path, &bytes)
    }

    /// What was kept in `kind` for the hash `of`.
    pub(crate) fn read<T: DeserializeOwned>(&self, kind: &str, of: &Hash) -> Option<T> {
        let path = self.dir.join(kind).join(format!("{}.json", hex(of)));
        serde_json::from_slice(&fs::read(path).ok()?).ok()
    }

    /// Keeps `value` in `kind` for the hash `of`. A lost one is read again later.
    pub(crate) fn write(&self, kind: &str, of: &Hash, value: &impl Serialize) {
        let path = self.dir.join(kind).join(format!("{}.json", hex(of)));
        if let Ok(bytes) = serde_json::to_vec(value) {
            let _ = self.counted(&path, &bytes);
        }
    }

    /// Writes `bytes` at `path` in the store, and counts what the store gained or lost by it.
    fn counted(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        let before = fs::metadata(path).map_or(0, |meta| meta.len());
        write(path, bytes)?;
        let after = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        let change = i128::from(after) - i128::from(before);
        size::add(&self.dir, i64::try_from(change).unwrap_or(i64::MAX));
        Ok(())
    }

    /// The lock of `key`, once no other compile of the machine holds it, and whether this one
    /// waited. After [`WAIT`] the compile goes on without it.
    pub(crate) fn lock(&self, key: &Hash) -> (Option<flock::FileLock>, bool) {
        let path = self.dir.join("locks").join(hex(key));
        let Ok(file) = flock::open_lock_file(&path) else {
            return (None, false);
        };
        let limit = Instant::now() + WAIT;
        let mut waited = false;
        let mut file = file;
        loop {
            match flock::FileLock::try_exclusive(file) {
                Ok(lock) => return (Some(lock), waited),
                Err(fs::TryLockError::WouldBlock) if Instant::now() < limit => {}
                Err(_) => return (None, waited),
            }
            waited = true;
            std::thread::sleep(POLL);
            let Ok(again) = flock::open_lock_file(&path) else {
                return (None, waited);
            };
            file = again;
        }
    }
}

/// The hex name of a hash.
pub(crate) fn hex(hash: &[u8]) -> String {
    fastgate_base::hex::encode(hash)
}

fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    atomic::write_unflushed(path, bytes).map_err(|why| io::Error::other(why.cause))
}

/// Whether `path` lies on a local file system, whose times its own clock stamps. Another
/// machine's clock stamps the files of a network share.
#[cfg(target_os = "linux")]
pub(crate) fn local(path: &Path) -> bool {
    const LOCAL: [i128; 8] = [
        0xEF53,      // ext2, ext3, ext4
        0x9123_683E, // btrfs
        0x5846_5342, // xfs
        0x0102_1994, // tmpfs
        0x794C_7630, // overlayfs
        0x2FC1_2FC1, // zfs
        0xF2F5_2010, // f2fs
        0xCA45_1A4E, // bcachefs
    ];
    let kind = rustix::fs::statfs(path).map(|fs| i128::from(fs.f_type));
    kind.is_ok_and(|kind| LOCAL.contains(&kind))
}

/// As above, on macOS.
#[cfg(target_os = "macos")]
pub(crate) fn local(path: &Path) -> bool {
    let Ok(fs) = rustix::fs::statfs(path) else {
        return false;
    };
    let name: Vec<u8> = fs
        .f_fstypename
        .iter()
        .take_while(|c| **c != 0)
        .map(|c| *c as u8)
        .collect();
    matches!(&name[..], b"apfs" | b"hfs")
}

/// As above, elsewhere: no file system is trusted.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(crate) fn local(_: &Path) -> bool {
    false
}

/// A name no other process or call of this one uses.
fn unique() -> String {
    super::unique()
}

/// A copy of `from` at `to` that shares its blocks until one of them is written.
#[cfg(target_os = "linux")]
fn clone(from: &Path, to: &Path) -> io::Result<()> {
    let source = fs::File::open(from)?;
    let target = fs::File::create_new(to)?;
    rustix::fs::ioctl_ficlone(&target, &source).inspect_err(|_| {
        let _ = fs::remove_file(to);
    })?;
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn clone(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(test)]
mod tests;
