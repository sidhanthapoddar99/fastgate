//! The hash of a file's bytes for as long as the file keeps its [`Identity`], so a compile that
//! reads hundreds of headers asks the disk one `stat` for each.
//!
//! `index` holds records sorted by device and inode. Each compile appends what it hashed to
//! `index.add`, and the next build folds that in. A record is kept only for a file that was
//! written before the hash began, so a later write always gives the file another identity. Every
//! record carries a check of its own bytes, so a torn or zeroed one is read as none.

use super::clock::{Identity, Time};
use fastgate_base::parallel;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;

/// A SHA-256 digest.
pub(crate) type Hash = [u8; 32];

const INDEX: &str = "index";
const ADDED: &str = "index.add";
/// device, inode, size, mtime and ctime as seconds and nanoseconds, the hash, and the check.
const RECORD: usize = 8 * 3 + (8 + 4) * 2 + 32 + 8;
/// Past this many records the index starts again from the newest ones.
const MOST: usize = 500_000;

type Key = (u64, u64);

/// What one process knows of the index.
pub(crate) struct Index {
    known: HashMap<Key, (Identity, Hash)>,
    added: Vec<u8>,
    /// Whether each device is a local file system, whose times can be trusted.
    local: HashMap<u64, bool>,
}

impl Index {
    /// The records of `dir`, those added since the last fold too. A missing index is empty.
    pub(crate) fn load(dir: &Path) -> Self {
        let mut known = HashMap::new();
        for name in [INDEX, ADDED] {
            let bytes = fs::read(dir.join(name)).unwrap_or_default();
            for (id, hash) in bytes
                .as_chunks::<RECORD>()
                .0
                .iter()
                .filter_map(|record| decode(record))
            {
                known.insert((id.dev, id.ino), (id, hash));
            }
        }
        Self {
            known,
            added: Vec::new(),
            local: HashMap::new(),
        }
    }

    /// The hash of the file at `path` and the identity it had while it was read. A file that changed
    /// while it was read is an error. The hash is remembered when the file was written before
    /// `moment` on a local file system.
    pub(crate) fn hash(&mut self, path: &Path, moment: Time) -> io::Result<(Hash, Identity)> {
        let id = Identity::of(&fs::metadata(path)?);
        if let Some(hash) = self.known_as(&id) {
            return Ok((hash, id));
        }
        let (hash, id) = read(path)?;
        self.remember(path, &id, hash, moment);
        Ok((hash, id))
    }

    /// Reads those of `paths` that the index does not know, `width` at a time, so that
    /// [`Self::hash`] finds them. One that cannot be read is left to it, which says why.
    #[cfg_attr(not(any(test, target_os = "linux")), expect(dead_code))]
    pub(crate) fn learn(&mut self, paths: &[&Path], moment: Time, width: usize) {
        let unknown = |path: &&Path| {
            fs::metadata(path).is_ok_and(|meta| self.known_as(&Identity::of(&meta)).is_none())
        };
        let unknown: Vec<&Path> = paths.iter().copied().filter(unknown).collect();
        let done = parallel::ordered(&unknown, width, |path| read(path).ok());
        for (path, done) in unknown.iter().zip(done) {
            if let Some((hash, id)) = done.flatten() {
                self.remember(path, &id, hash, moment);
            }
        }
    }

    fn known_as(&self, id: &Identity) -> Option<Hash> {
        let (known, hash) = self.known.get(&(id.dev, id.ino))?;
        (known == id).then_some(*hash)
    }

    fn remember(&mut self, path: &Path, id: &Identity, hash: Hash, moment: Time) {
        let local = *self
            .local
            .entry(id.dev)
            .or_insert_with(|| super::local(path));
        if local && id.settled(moment) {
            self.added.extend_from_slice(&encode(id, &hash));
            self.known.insert((id.dev, id.ino), (*id, hash));
        }
    }

    /// Appends what this process hashed, for later ones, and gives how many bytes. A lost record
    /// costs a hash later, never an answer.
    pub(crate) fn keep(&self, dir: &Path) -> io::Result<usize> {
        if self.added.is_empty() {
            return Ok(0);
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join(ADDED))?;
        file.write_all(&self.added)?;
        Ok(self.added.len())
    }
}

/// The hash of the bytes of the file at `path`, and its identity, which stayed the same while it
/// was read.
pub(crate) fn read(path: &Path) -> io::Result<(Hash, Identity)> {
    let mut file = File::open(path)?;
    let before = Identity::of(&file.metadata()?);
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; 1 << 16];
    loop {
        match file.read(&mut buffer)? {
            0 => break,
            n => hasher.update(&buffer[..n]),
        }
    }
    let after = Identity::of(&file.metadata()?);
    if before != after {
        return Err(io::Error::other(format!(
            "{} changed while it was read",
            path.display()
        )));
    }
    Ok((hasher.finalize().into(), before))
}

/// Folds the records added since the last fold into the index of `dir`, and gives how many bytes
/// the folder gained by it, or lost. Records that a compile appends meanwhile land in a new file and
/// wait for the next fold.
pub(crate) fn fold(dir: &Path) -> io::Result<i64> {
    let taken = dir.join(format!("{ADDED}.{}", std::process::id()));
    match fs::rename(dir.join(ADDED), &taken) {
        Err(why) if why.kind() == io::ErrorKind::NotFound => return Ok(0),
        moved => moved?,
    }
    let mut all: BTreeMap<Key, (Identity, Hash)> = BTreeMap::new();
    let old = fs::read(dir.join(INDEX)).unwrap_or_default();
    let added = fs::read(&taken)?;
    if old.len() / RECORD < MOST {
        all.extend(
            old.as_chunks::<RECORD>()
                .0
                .iter()
                .filter_map(|record| keyed(record)),
        );
    }
    all.extend(
        added
            .as_chunks::<RECORD>()
            .0
            .iter()
            .filter_map(|record| keyed(record)),
    );
    let mut bytes = Vec::with_capacity(all.len() * RECORD);
    for (id, hash) in all.values() {
        bytes.extend_from_slice(&encode(id, hash));
    }
    let written = fastgate_base::fs::atomic::write_unflushed(&dir.join(INDEX), &bytes);
    written.map_err(|why| io::Error::other(why.cause))?;
    fs::remove_file(taken)?;
    let change = bytes.len() as i128 - old.len() as i128 - added.len() as i128;
    Ok(i64::try_from(change).unwrap_or(i64::MAX))
}

fn keyed(record: &[u8]) -> Option<(Key, (Identity, Hash))> {
    let (id, hash) = decode(record)?;
    Some(((id.dev, id.ino), (id, hash)))
}

fn encode(id: &Identity, hash: &Hash) -> [u8; RECORD] {
    let mut record = [0; RECORD];
    let mut at = 0;
    let mut put = |bytes: &[u8]| {
        record[at..at + bytes.len()].copy_from_slice(bytes);
        at += bytes.len();
    };
    put(&id.dev.to_le_bytes());
    put(&id.ino.to_le_bytes());
    put(&id.size.to_le_bytes());
    for time in [id.mtime, id.ctime] {
        put(&time.secs.to_le_bytes());
        put(&u32::try_from(time.nanos).unwrap_or(u32::MAX).to_le_bytes());
    }
    put(hash);
    let check = Sha256::digest(&record[..RECORD - 8]);
    record[RECORD - 8..].copy_from_slice(&check[..8]);
    record
}

fn decode(record: &[u8]) -> Option<(Identity, Hash)> {
    let check = Sha256::digest(&record[..RECORD - 8]);
    if record[RECORD - 8..] != check[..8] {
        return None;
    }
    let u64_at = |at: usize| u64::from_le_bytes(record[at..at + 8].try_into().unwrap_or_default());
    let time_at = |at: usize| Time {
        secs: i64::from_le_bytes(record[at..at + 8].try_into().unwrap_or_default()),
        nanos: i64::from(u32::from_le_bytes(
            record[at + 8..at + 12].try_into().unwrap_or_default(),
        )),
    };
    let id = Identity {
        dev: u64_at(0),
        ino: u64_at(8),
        size: u64_at(16),
        mtime: time_at(24),
        ctime: time_at(36),
    };
    Some((id, record[48..80].try_into().ok()?))
}

#[cfg(test)]
mod tests;
