//! Gives each checkout its own lists of opened files back.
//!
//! Go finds a saved result in two steps. Under the test program and its arguments it keeps the list
//! of what the tests opened and asked for when they last ran, line by line, and under that list and
//! the state of its files the result. With `-trimpath` every worktree builds the same program, so
//! the last one to run leaves its list there. Tests that run side by side write theirs in another
//! order each time, and an absolute name lies outside every other checkout. So the list of another
//! run leads to no result here, although this checkout's own is still saved.
//!
//! So each checkout keeps a copy of the small index entries that lead to its own lists. Before a
//! run it puts back those that another checkout replaced. That is what Go would have found with no
//! other checkout, and Go still compares every file on the list, so an answer proves the same.
//!
//! Only entries that Go wrote are put back, byte for byte. Whatever has another form than the one
//! known here, or cannot be read or written, is left alone, and then the package runs again.

use fastgate_base::fs::atomic;
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// The file with a checkout's entries, beside its mark in Go's cache.
const FILE: &str = "lists";
/// Scheduling hint after the fixed-size entries. Older readers ignore the short last chunk.
/// It can only change when Go is asked, never which packages run or which answers count.
const MIXED: &[u8] = b"mixed";
/// How Go starts a list of what a test opened.
const MAGIC: &[u8] = b"# test log\n";
/// An index entry: `v1`, the ID of what was asked, the ID of the answer, its size and the time.
const ENTRY: usize = 3 + 65 + 65 + 21 + 21;
/// The most entries a checkout keeps, those that Go used last. A change of a whole project of a
/// hundred packages leaves two for each.
const MOST: usize = 1000;
/// Go removes what nobody used for so long, so the lists of an older run lead nowhere.
const OLD: Duration = Duration::from_secs(5 * 24 * 3600);
const MINUTE: u64 = 60_000_000_000;

/// When Go saved the results of one package: from its `ok` line to its end, each as the
/// nanoseconds since the minute began, which no time zone changes.
pub(crate) type Saving = (u64, u64);

/// The index entries of one checkout, taken from its file for the time of a run. So a run that is
/// killed leaves none, and no later one puts an older list over what that run left.
pub(crate) struct Lists {
    /// The last list had both packages that can rest and packages that must run fresh.
    pub(crate) mixed: bool,
    /// Go's build cache.
    cache: PathBuf,
    file: PathBuf,
    entries: Vec<Vec<u8>>,
}

/// What one index entry says.
struct Entry<'a> {
    asked: &'a str,
    answer: &'a str,
    size: u64,
    time: u64,
}

impl<'a> Entry<'a> {
    /// `None` for anything but an entry as Go writes it.
    fn of(bytes: &'a [u8]) -> Option<Self> {
        let line = std::str::from_utf8(bytes)
            .ok()
            .filter(|_| bytes.len() == ENTRY)?;
        let mut words = line
            .strip_prefix("v1 ")?
            .strip_suffix('\n')?
            .split_ascii_whitespace();
        let hex =
            |id: &&str| id.len() == 64 && id.bytes().all(|b| b"0123456789abcdef".contains(&b));
        let entry = Self {
            asked: words.next().filter(hex)?,
            answer: words.next().filter(hex)?,
            size: words.next()?.parse().ok()?,
            time: words.next()?.parse().ok()?,
        };
        let Self {
            asked,
            answer,
            size,
            time,
        } = &entry;
        (format!("v1 {asked} {answer} {size:20} {time:20}\n") == line).then_some(entry)
    }

    /// Whether Go wrote it in one of `savings`.
    fn within(&self, savings: &[Saving]) -> bool {
        let at = self.time % MINUTE;
        let holds = |(from, to): &Saving| {
            // A saving can go on into the next minute.
            if from <= to {
                (from..=to).contains(&&at)
            } else {
                at >= *from || at <= *to
            }
        };
        savings.iter().any(holds)
    }
}

impl Lists {
    /// Takes the entries that the checkout whose folder in `cache` is `folder` keeps.
    pub(crate) fn take(cache: &Path, folder: &Path) -> Self {
        let file = folder.join(FILE);
        let kept = fs::read(&file).unwrap_or_default();
        let taken = fs::remove_file(&file).is_ok();
        let (entries, hint) = kept.as_chunks::<ENTRY>();
        Self {
            mixed: taken && hint == MIXED,
            entries: entries
                .iter()
                .filter(|_| taken)
                .map(|e| e.to_vec())
                .collect(),
            cache: cache.to_owned(),
            file,
        }
    }

    /// Puts each entry back where another checkout replaced it, and says how many.
    pub(crate) fn put_back(&self) -> usize {
        let put = |bytes: &&Vec<u8>| {
            let mine = Entry::of(bytes)?;
            let path = self.at(mine.asked, 'a');
            let now = fs::read(&path).ok()?;
            let now = Entry::of(&now).filter(|now| now.asked == mine.asked)?;
            let replaced = now.answer != mine.answer && self.is_list(&now) && self.is_list(&mine);
            let put = replaced.then(|| atomic::write_unflushed(&path, bytes));
            put?.ok()
        };
        self.entries
            .iter()
            .filter(|bytes| put(bytes).is_some())
            .count()
    }

    /// Keeps the entries for the next run, with those that lead to the lists of this one: Go wrote
    /// them since `start` and in one of `savings`.
    pub(crate) fn keep(self, start: SystemTime, savings: &[Saving]) {
        let used = |path: &Path| fs::metadata(path).ok()?.modified().ok();
        let mut kept = BTreeMap::new();
        for bytes in &self.entries {
            let path = Entry::of(bytes).map(|entry| self.at(entry.asked, 'a'));
            if let Some((at, path)) = path.and_then(|path| Some((used(&path)?, path))) {
                kept.insert(path, (at, bytes.clone()));
            }
        }
        let folders = (0..=u8::MAX).filter(|_| !savings.is_empty());
        for path in folders.flat_map(|name| entries(&self.cache.join(format!("{name:02x}")))) {
            let Some(at) = used(&path).filter(|at| *at >= start) else {
                continue;
            };
            let bytes = fs::read(&path).unwrap_or_default();
            let own = |entry: &Entry<'_>| {
                path == self.at(entry.asked, 'a') && entry.within(savings) && self.is_list(entry)
            };
            if Entry::of(&bytes).is_some_and(|entry| own(&entry)) {
                kept.insert(path, (at, bytes));
            }
        }
        let mut kept: Vec<_> = kept.into_values().collect();
        kept.sort_unstable_by(|(one, _), (other, _)| other.cmp(one));
        kept.truncate(MOST);
        if !kept.is_empty() || self.mixed {
            let mut bytes: Vec<u8> = kept.into_iter().flat_map(|(_, bytes)| bytes).collect();
            if self.mixed {
                bytes.extend_from_slice(MIXED);
            }
            let _ = atomic::write_unflushed(&self.file, &bytes);
        }
        let checkouts = self.file.ancestors().nth(2).map(fs::read_dir);
        for checkout in checkouts.into_iter().flatten().flatten().flatten() {
            let file = checkout.path().join(FILE);
            if used(&file).is_some_and(|at| at.elapsed().is_ok_and(|age| age > OLD)) {
                let _ = fs::remove_file(file);
            }
        }
    }

    /// Whether the answer is a whole list of what a test opened.
    fn is_list(&self, entry: &Entry<'_>) -> bool {
        let start = fs::File::open(self.at(entry.answer, 'd')).and_then(|mut file| {
            let mut start = [0; MAGIC.len()];
            file.read_exact(&mut start)?;
            Ok(start == MAGIC && file.metadata()?.len() == entry.size)
        });
        start.unwrap_or(false)
    }

    /// Where Go keeps the index entry (`a`) or the data (`d`) of an ID.
    fn at(&self, id: &str, kind: char) -> PathBuf {
        self.cache.join(&id[..2]).join(format!("{id}-{kind}"))
    }
}

/// The index entries in one folder of Go's cache.
fn entries(folder: &Path) -> Vec<PathBuf> {
    let files = fs::read_dir(folder).into_iter().flatten().flatten();
    let paths = files.map(|file| file.path());
    let index = |path: &PathBuf| path.to_str().is_some_and(|path| path.ends_with("-a"));
    paths.filter(index).collect()
}

#[cfg(test)]
mod tests;
