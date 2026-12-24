//! A refreshed copy of a checkout's index, kept for later looks and later commands.
//!
//! Git trusts the times of a file only when the file is older than the index. A clone, a new
//! worktree and a switch of branches write their files in the second in which Git writes the index,
//! so Git reads each of them again at every look, until a command such as `git status` writes the
//! index anew. In a checkout that `cp`, a cache or an image brought, each file is another one than
//! the index knows, with the same result. fastgate has Git refresh a copy of the index once, and
//! the copy serves every look while the checkout's index is the same file. It never refreshes that
//! index itself, because Git holds `index.lock` meanwhile: a commit in that moment fails, and a Git
//! that is killed leaves the lock behind for good.

use super::run::git_with;
use fastgate_base::fs::file::{quiet_before, time_of};
use fastgate_base::fs::{atomic, inspect::Identity, regular};
use fastgate_base::hex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Cursor, Read, Seek, SeekFrom, Take};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const LARGEST: usize = 1 << 30;

/// The last word has Git write the index anew and whole, also when the config says to split it. A
/// Git too old for that word refuses it before it looks at a file.
const REFRESH: [&str; 8] = [
    "-c",
    "core.symlinks=true",
    "-c",
    "core.fsmonitor=false",
    "update-index",
    "-q",
    "--refresh",
    "--force-write-index",
];

/// Finds the folder of the copies.
type Find = Box<dyn Fn() -> Option<PathBuf> + Send + Sync>;

/// How to find the folder, and whether this process may write there.
static FOLDER: OnceLock<(Find, bool)> = OnceLock::new();

/// Lets the looks of this process keep refreshed indexes in the folder that `find` gives, one for
/// each checkout, or only take the ones that are there when it `may_write` none. A look asks for
/// the folder when a refresh pays and not before, because most checkouts never need one.
pub fn keep_indexes_in(
    find: impl Fn() -> Option<PathBuf> + Send + Sync + 'static,
    may_write: bool,
) {
    let _ = FOLDER.set((Box::new(find), may_write));
}

/// The first line of a kept file, after the digest of the rest. The index follows it.
#[derive(Deserialize, Serialize)]
struct Head {
    top: PathBuf,
    /// The checkout's index that was refreshed, and the hash at its end.
    source: (Identity, String),
    /// The time of the refreshed index, in seconds.
    time: i64,
}

/// Puts a refreshed index in the place of `copy`, which has the bytes and the time of the index
/// `source` of the checkout at `top`. When that saves no time or anything fails, `copy` stays.
pub(super) fn refresh(top: &Path, source: &Identity, copy: &Path) -> Option<()> {
    let (find, may_write) = FOLDER.get()?;
    // Git compares a file that is no older than its index by content, and trusts the times of any
    // other. So a kept index has the time of the moment before Git began to write it, also when it
    // is copied for a later look: with a newer time, Git would take a file that was edited in that
    // same moment for unchanged. The moment is two seconds long, because the clock of the
    // checkout's disk can be coarser than that of the folder for temporary files.
    let time = quiet_before(SystemTime::now()).0;
    let written = time_of(fs::metadata(copy).ok()?.modified().ok()?).0;
    if written >= time {
        return None;
    }
    let index = Index::read(File::open(copy).ok()?, written..time)?;
    if !index.pays() && !index.is_of_other_files(top, time) {
        return None;
    }
    let folder = find()?;
    let name = hex::encode(Sha256::digest(top.as_os_str().as_encoded_bytes()));
    let file = folder.join(format!("{name}.index"));
    let source = (source.clone(), hex::encode(index.hash));
    let fresh = copy.with_extension("fresh");
    let kept = regular::read(&file, LARGEST).ok().flatten();
    // A copy from after this moment was written before somebody set the clock back.
    if let Some((head, kept)) = kept.as_deref().and_then(opened)
        && head.source == source
        && head.time <= time
        && Index::read(Cursor::new(kept), head.time..time).is_some_and(|index| !index.pays())
    {
        fs::write(&fresh, kept).ok()?;
        set_time(&fresh, head.time)?;
        return fs::rename(&fresh, copy).ok();
    }
    if !may_write {
        return None;
    }
    fs::copy(copy, &fresh).ok()?;
    set_time(&fresh, written)?;
    git_with(top, &REFRESH, &[], Some(&fresh)).ok()?;
    set_time(&fresh, time)?;
    let refreshed = fs::read(&fresh).ok()?;
    if Index::read(Cursor::new(&refreshed), 0..time)?.is_unsure {
        return None;
    }
    fs::rename(&fresh, copy).ok()?;
    let top = top.to_owned();
    let mut rest = serde_json::to_vec(&Head { top, source, time }).ok()?;
    rest.push(b'\n');
    rest.extend(refreshed);
    let digest = hex::encode(Sha256::digest(&rest));
    let made = atomic::private_dir_builder()
        .recursive(true)
        .create(&folder);
    made.ok()?;
    atomic::write_unflushed(&file, &[digest.as_bytes(), &rest].concat()).ok()?;
    for other in fs::read_dir(&folder).ok()?.flatten() {
        remove_with_its_checkout(&other.path());
    }
    Some(())
}

fn remove_with_its_checkout(kept: &Path) -> Option<()> {
    let mut line = Vec::new();
    let mut file = BufReader::new(File::open(kept).ok()?);
    file.read_until(b'\n', &mut line).ok()?;
    let head: Head = serde_json::from_slice(line.get(64..)?).ok()?;
    (!head.top.exists()).then(|| fs::remove_file(kept).ok())?
}

/// What a kept file holds, when it is whole.
fn opened(file: &[u8]) -> Option<(Head, &[u8])> {
    let (digest, rest) = file.split_at_checked(64)?;
    let end = rest.iter().position(|&byte| byte == b'\n')?;
    let head = serde_json::from_slice(&rest[..end]).ok()?;
    let whole = hex::encode(Sha256::digest(rest)).as_bytes() == digest;
    whole.then_some((head, &rest[end + 1..]))
}

fn set_time(file: &Path, seconds: i64) -> Option<()> {
    let time = UNIX_EPOCH + Duration::from_secs(seconds.try_into().ok()?);
    let file = File::options().write(true).open(file).ok()?;
    file.set_modified(time).ok()
}

/// What an index says of itself, in the form of `gitformat-index(5)`.
struct Index {
    files: u32,
    /// How often Git would read a file again, or 64 KiB more of a large one.
    reads: u64,
    hash: Vec<u8>,
    /// Whether a file has an older time than the seconds `again` end with, and changed after them:
    /// somebody put its time back. Git does not see that it may be edited again in that moment.
    is_unsure: bool,
    /// Sixteen entries spread over the index with their paths, and none for its version 4, which
    /// leaves out what a path has in common with the one before.
    sample: Vec<(Entry, Vec<u8>)>,
}

impl Index {
    /// Counts what Git would read again of the files written in the seconds `again`. `None` for an
    /// index whose refreshed copy could answer otherwise than the index itself, or that this does
    /// not know: one with an entry that has a flag or is in conflict, one that Git splits or keeps
    /// sparse, one with the state of a file monitor, and one without its hash.
    fn read(mut index: impl Read + Seek, again: Range<i64>) -> Option<Self> {
        // A repository names its files by SHA-1 or by SHA-256.
        [20, 32]
            .into_iter()
            .find_map(|width| Self::with(&mut index, width, &again))
    }

    fn with(index: &mut (impl Read + Seek), width: usize, again: &Range<i64>) -> Option<Self> {
        let mut hash = vec![0; width];
        let end = SeekFrom::End(-i64::try_from(width).ok()?);
        let length = index.seek(end).ok()?;
        index.read_exact(&mut hash).ok()?;
        index.rewind().ok()?;
        let mut body = Pieces::of(index.take(length));
        let head = body.ahead()?;
        let (version, files) = (number(head, 4)?, number(head, 8)?);
        if !head.starts_with(b"DIRC")
            || !(2..=4).contains(&version)
            || hash.iter().all(|&byte| byte == 0)
        {
            return None;
        }
        body.skip(12)?;
        let (mut reads, mut is_unsure, mut sample) = (0, false, Vec::new());
        let part = |nth: u32| u64::from(nth) * 16 / u64::from(files);
        for nth in 0..files {
            let (entry, path, length) = Entry::read(body.ahead()?, width, version)?;
            if again.contains(&entry.written.into()) && !entry.is_submodule {
                reads += 1 + u64::from(entry.size) / (64 << 10);
                is_unsure |= i64::from(entry.changed) >= again.end;
            }
            if version != 4 && part(nth) != part(nth + 1) {
                sample.push((entry, path.to_vec()));
            }
            body.skip(length)?;
        }
        while let ahead @ [_, ..] = body.ahead()? {
            let known = [b"TREE", b"REUC", b"UNTR", b"EOIE", b"IEOT"];
            if !known.contains(&ahead.get(..4)?.try_into().ok()?) {
                return None;
            }
            let length = 8 + usize::try_from(number(ahead, 4)?).ok()?;
            body.skip(length)?;
        }
        Some(Self {
            files,
            reads,
            hash,
            is_unsure,
            sample,
        })
    }

    /// Whether the reads make up for a refresh, which looks at the times of every file. To read a
    /// file takes about fifty times as long as that.
    fn pays(&self) -> bool {
        self.reads > 100 + u64::from(self.files) / 50
    }

    /// Whether at least half of the sample are other files than the index knows, as in a copied
    /// checkout, so that Git would read about as many of all files. The sample decides only
    /// whether a refresh pays, never what counts as changed: a wrong guess costs one call of Git.
    /// A file that changed at `time` or later does not count, because its refresh is not kept.
    fn is_of_other_files(&self, top: &Path, time: i64) -> bool {
        let others = self.sample.iter();
        let others = others.filter(|(entry, path)| entry.is_another(top, path, time));
        self.files > 100 && !self.sample.is_empty() && others.count() * 2 >= self.sample.len()
    }
}

/// An index file that is read through one small buffer. The fresh memory for a whole index of ten
/// megabytes would take longer than all that is done with it.
struct Pieces<R> {
    rest: Take<R>,
    held: Vec<u8>,
    at: usize,
}

impl<R: Read> Pieces<R> {
    const LONGEST_ENTRY: usize = 8 << 10;
    const PIECE: u64 = 64 << 10;

    fn of(rest: Take<R>) -> Self {
        let (held, at) = (Vec::new(), 0);
        Self { rest, held, at }
    }

    /// The next bytes: one entry at least, or all that are left.
    fn ahead(&mut self) -> Option<&[u8]> {
        if self.held.len() - self.at < Self::LONGEST_ENTRY && self.rest.limit() > 0 {
            self.held.drain(..self.at);
            self.at = 0;
            let mut piece = self.rest.by_ref().take(Self::PIECE);
            piece.read_to_end(&mut self.held).ok()?;
        }
        self.held.get(self.at..)
    }

    /// Goes on behind the next `length` bytes. `None` when there are not that many.
    fn skip(&mut self, length: usize) -> Option<()> {
        self.at += length;
        if let Some(beyond @ 1..) = self.at.checked_sub(self.held.len()) {
            let beyond = u64::try_from(beyond).ok()?;
            let passed = io::copy(&mut self.rest.by_ref().take(beyond), &mut io::sink());
            self.at = self.held.len();
            return (passed.ok()? == beyond).then_some(());
        }
        Some(())
    }
}

/// What an index says of one file.
struct Entry {
    /// The seconds in which the file last changed in any way and was last written.
    changed: u32,
    written: u32,
    inode: u32,
    size: u32,
    /// Git never compares the times of a submodule's folder.
    is_submodule: bool,
}

impl Entry {
    /// The entry that `bytes` begin with, its path and its length. `None` for one with a flag.
    fn read(bytes: &[u8], width: usize, version: u32) -> Option<(Self, &[u8], usize)> {
        // The times and ids of the file, the name of its content, two bytes, and its path.
        let flags = 40 + width;
        let &[high, low] = bytes.get(flags..flags + 2)? else {
            return None;
        };
        if high & 0xf0 != 0 {
            return None;
        }
        let ends = |from: usize, byte: fn(u8) -> bool| {
            let end = bytes.get(from..)?.iter().position(|&it| byte(it))?;
            Some(from + end)
        };
        let path = match version {
            // A number of one or more bytes stands before the path.
            4 => ends(flags + 2, |byte| byte < 0x80)? + 1,
            _ => flags + 2,
        };
        let end = match usize::from(high) << 8 | usize::from(low) {
            length if version != 4 && length < 0xfff => path + length,
            _ => ends(path, |byte| byte == 0)?,
        };
        let entry = Self {
            changed: number(bytes, 0)?,
            written: number(bytes, 8)?,
            inode: number(bytes, 20)?,
            size: number(bytes, 36)?,
            is_submodule: number(bytes, 24)? == 0o160_000,
        };
        let length = match version {
            4 => end + 1,
            _ => end / 8 * 8 + 8,
        };
        Some((entry, bytes.get(path..end)?, length))
    }

    /// Whether the file at `path` is another one than the entry knows: the times and the inode that
    /// Git compares differ. For Windows, Git has no inode, and takes the time of the creation.
    fn is_another(&self, top: &Path, path: &[u8], time: i64) -> bool {
        #[cfg(unix)]
        let ids = |found: fs::Metadata| {
            use std::os::unix::fs::MetadataExt;
            (found.ctime(), found.ino())
        };
        #[cfg(windows)]
        let ids = |found: fs::Metadata| {
            let created = found.created().map_or(0, |at| time_of(at).0);
            (created, self.inode.into())
        };
        let path = super::git_path(path).map(|path| top.join(path));
        let found = path.ok().and_then(|path| fs::symlink_metadata(path).ok());
        // An index holds the low half of each number.
        let is = |known: u32, now: u64| u64::from(known) == now & u64::from(u32::MAX);
        found.map(ids).is_some_and(|(changed, inode)| {
            changed < time && (!is(self.changed, changed.cast_unsigned()) || !is(self.inode, inode))
        })
    }
}

fn number(bytes: &[u8], at: usize) -> Option<u32> {
    let four = bytes.get(at..at + 4)?;
    Some(u32::from_be_bytes(four.try_into().ok()?))
}
