//! The marks that end passes: of the last end of all passes of a target, of its last failure over one
//! state of its files, and of its last start. Each is a small file beside the passes, and stands in
//! the key of every pass that is made after it. So a pass from before a mark has a key that no look
//! makes any more.
//!
//! The first two lie in a folder of their own, which the clean-up of the passes never enters. So no
//! full store of newer passes takes a mark away from a run that began before it. They lie beside the
//! passes too, because that is the one place that fastgate 0.7 reads and writes. Where the two places
//! say different things, a key holds both.

use super::super::{Results, Stored, VerdictKey, checkout_id, read, sealed};
use super::{Block, Outlives, PassKeys, Passes, Within};
use crate::key::feed;
use crate::maintenance::automatic::{self, PASS};
use crate::maintenance::{LockMode, step, with_ordinary};
use fastgate_base::fs::atomic::{self, Landed};
use sha2::{Digest, Sha256};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// What stands in a key's selector before the mark of the last end of all passes, before that of a
/// failure, and before that of a start, in this order.
const WORDS: [&str; 3] = [ENDED, SINCE, STARTED];
/// The folder of the marks, beside the passes.
pub(super) const MARKS: &str = "marks";
/// What stands between two marks of one kind in a key.
const AND: &str = "+";
/// What a mark of a failure ends with.
const RED: &str = "-red";
const ENDED: &str = " ended ";
const SINCE: &str = " since ";
const STARTED: &str = " started ";

impl Passes<'_> {
    /// Makes each key find no pass from before the last failure that `failed` remembers, over the
    /// same files, nor from before the target's last start in this checkout. The failure can be one
    /// of another part or another build, and still lie in what the keys are for.
    pub fn since_failure<'k>(
        &self,
        keys: impl IntoIterator<Item = &'k mut VerdictKey>,
        failed: &VerdictKey,
    ) {
        self.store.settle_blocks();
        self.store.restore(&failed.target, self.run);
        self.store.begin_era();
        for mark in [self.store.failure(failed), self.store.ended(&failed.target)] {
            self.store.adopt(&mark, self.run);
        }
        // Without the lock, a block that another run is only just making looks like one that was left.
        let any = self.store.failure(failed);
        let marks = with_ordinary(&any, LockMode::Shared, |_| self.marks(failed));
        let suffix = marks.unwrap_or_else(|_| self.marks(failed)).concat();
        for key in keys {
            key.selector.push_str(&suffix);
        }
    }

    /// Marks the start of the target whose failures `failed` remembers. `keys` are from now on those
    /// of a pass that this very start makes.
    ///
    /// Within the checkout, no earlier pass answers there any more. A failure that `keys` already
    /// count stays in them, so one that came since then still ends that pass.
    ///
    /// Within the project, no earlier pass that `failed` can end answers in any checkout. A failure
    /// of the same run stands: the start leaves its mark, so no green end beside it stores a pass.
    ///
    /// Where the mark cannot be written, the passes of the target are taken back, and this start
    /// stores none.
    pub fn start<'k>(
        &self,
        keys: impl IntoIterator<Item = &'k mut VerdictKey>,
        failed: &VerdictKey,
        within: Within,
    ) -> Result<(), Outlives> {
        let start = unique(self.run);
        let written = match within {
            Within::Checkout => {
                renew(keys, STARTED, &start);
                self.mark_started(failed, &start)
            }
            Within::Project => {
                let was_red = self.mark_since(failed, &start);
                if !matches!(was_red, Ok(true)) {
                    renew(keys, SINCE, &start);
                }
                was_red.map(drop)
            }
        };
        let ended = written.is_ok() || self.store.withdraw(&failed.target);
        ended.then_some(()).ok_or(Outlives::NothingWorked)
    }

    /// Writes the mark `start` for this checkout alone.
    fn mark_started(&self, failed: &VerdictKey, start: &str) -> io::Result<()> {
        with_ordinary(&self.started(failed), LockMode::Exclusive, |path| {
            automatic::write(path, &text(start)?)
        })?
    }

    /// Writes the mark `start` in the place of that of the last failure, and says whether one of this
    /// run stands there and stays. No failure comes between the look and the mark.
    fn mark_since(&self, failed: &VerdictKey, start: &str) -> io::Result<bool> {
        with_ordinary(&self.store.failure(failed), LockMode::Exclusive, |path| {
            if self.failed_here(failed) {
                return Ok(true);
            }
            let (_, beside) = write(path, start)?;
            match beside {
                true => Ok(false),
                false => Err(io::ErrorKind::Other.into()),
            }
        })?
    }

    /// Marks a red end over the files of `failed`, and takes away the `block` of the attempt that ended
    /// so. The target's passes for other files stay. Asked before the end is told to anyone.
    ///
    /// Where the mark cannot be written, such as on a full disk, the block counts from now on, and the
    /// passes of the target are taken back for the versions that know no block. Where nothing of all
    /// that works, no run is refused, and the answer says that an older pass can come back.
    pub fn fail(&self, failed: &VerdictKey, block: Option<Block>) -> Result<(), Outlives> {
        let target = &failed.target;
        let marked = self.store.mark(&self.store.failure(failed), &red(self.run));
        let Ok(marked) = marked else {
            let blocked = block.is_some();
            drop(block);
            let ended = self.store.withdraw(target) || blocked;
            return ended.then_some(()).ok_or(Outlives::NothingWorked);
        };
        if let Some(block) = block {
            block.lift();
        }
        if !marked.beside {
            self.store.withdraw(target);
        }
        marked.on_disk()
    }

    /// Whether no failure, no other start and no end of all passes came since the key of the pass
    /// was made. A mark that cannot be read says no.
    pub(super) fn stands(&self, keys: PassKeys<'_>) -> bool {
        let marks = self.marks(keys.failed);
        let texts: Vec<&str> = marks.iter().map(String::as_str).collect();
        all_read(&texts) && marked(keys.pass).concat() == marks.concat()
    }

    /// Whether the last failure or start over the files of `failed` is a failure of this run.
    pub(super) fn failed_here(&self, failed: &VerdictKey) -> bool {
        let ids = self.store.failures(failed);
        ids.iter()
            .any(|id| id.starts_with(&format!("{}-", self.run)) && id.ends_with(RED))
    }

    /// What a key says of the last end of all the target's passes, of the last failure and of the
    /// last start, each empty when there is none.
    fn marks(&self, failed: &VerdictKey) -> [String; 3] {
        let started = mark_id(&self.started(failed)).into_iter().collect();
        [
            (ENDED, self.store.ids(&self.store.ended(&failed.target))),
            (SINCE, self.store.failures(failed)),
            (STARTED, started),
        ]
        .map(|(word, ids)| said(word, ids))
    }

    fn started(&self, failed: &VerdictKey) -> PathBuf {
        let checkout = checkout_id(self.root);
        let selector = &failed.selector;
        self.store
            .entry(&format!("{selector} started in {checkout}"))
    }
}

/// A mark that lies in its place.
pub(super) struct Marked {
    flushed: bool,
    /// Whether it lies beside the passes too.
    pub(super) beside: bool,
}

impl Marked {
    pub(super) fn on_disk(&self) -> Result<(), Outlives> {
        self.flushed.then_some(()).ok_or(Outlives::PowerCut)
    }
}

impl Results {
    /// Writes the mark `id` at `path` and in the folder of the marks, and waits until the disk holds
    /// it. It has the store alone while it writes, so it waits for a run that stores or accepts a pass
    /// at this moment. Nobody waits for the disk with it.
    pub(super) fn mark(&self, path: &Path, id: &str) -> io::Result<Marked> {
        let (landed, beside) = with_ordinary(path, LockMode::Exclusive, |path| write(path, id))??;
        Ok(Marked {
            flushed: landed.flush(&self.folder.join(MARKS)).is_ok(),
            beside,
        })
    }

    /// Where the mark of the last end of every pass of `target` lies.
    pub(super) fn ended(&self, target: &str) -> PathBuf {
        self.entry(&format!("{target} ended"))
    }

    pub(super) fn failure(&self, failed: &VerdictKey) -> PathBuf {
        self.entry(&format!("{} failed", failed.selector))
    }

    /// The marks of the last failure, or the last start in any checkout, over the files of `failed`,
    /// with those that the blocks of attempts leave that ended without a word.
    fn failures(&self, failed: &VerdictKey) -> Vec<String> {
        let mark = self.failure(failed);
        let mut ids = self.ids(&mark);
        ids.extend(self.left_blocks(&mark));
        ids
    }

    /// What the mark at `path`, beside the passes, and that of the same name in the marks' own folder
    /// say.
    fn ids(&self, path: &Path) -> Vec<String> {
        [mark_id(path), mark_id(&own(path))]
            .into_iter()
            .flatten()
            .collect()
    }

    /// Gives the mark at `path`, which an older version of fastgate wrote, a place among our own.
    /// That version takes its marks away together with its passes, and a result that lies somewhere
    /// else, such as one of the run graph, would answer again.
    ///
    /// The place can hold another mark, and nobody knows which of the two is the last. So a new one
    /// takes the place of both.
    fn adopt(&self, path: &Path, run: &str) {
        if !self.writable || foreign(path).is_none() {
            return;
        }
        // Where that does not work, the key holds what it finds, as before.
        let _ = with_ordinary(path, LockMode::Exclusive, |path| match foreign(path) {
            Some((id, None)) => {
                atomic::write_unflushed(&own(path), &text(&id)?).map_err(io::Error::other)
            }
            Some((_, Some(_))) => write(path, &unique(run)).map(drop),
            None => Ok(()),
        });
    }
}

/// The place in the marks' own folder of the mark at `path`, beside the passes.
fn own(path: &Path) -> PathBuf {
    let name = path.file_name().expect("a mark has a name");
    path.with_file_name(MARKS).join(name)
}

/// The mark at `path`, beside the passes, when our own folder does not hold the same one, with what
/// it holds.
fn foreign(path: &Path) -> Option<(String, Option<String>)> {
    let id = mark_id(path).filter(|id| !id.is_empty())?;
    let own = mark_id(&own(path));
    (own.as_ref() != Some(&id)).then_some((id, own))
}

impl VerdictKey {
    /// One number for all that had ended passes when this key was made: the marks in it, `era`, which
    /// lasted in the store then, and what [`Results::taken_back`] said then of its target. It is for a
    /// result that lies somewhere else than the passes. While the number is the same, nothing has ended
    /// a pass from its time. `None` when nobody can tell, and then the result must not answer.
    pub fn marks_in(&self, era: Option<&str>, taken_back: Option<&str>) -> Option<u64> {
        let marks = marked(self);
        let era = era.filter(|_| all_read(&marks))?;
        let mut hash = Sha256::new();
        feed(&mut hash, b"era", era.as_bytes());
        match taken_back? {
            "" => {}
            last => feed(&mut hash, b"taken back", last.as_bytes()),
        }
        for mark in marks {
            feed(&mut hash, b"mark", mark.as_bytes());
        }
        let digest: [u8; 32] = hash.finalize().into();
        Some(u64::from_be_bytes(*digest.first_chunk()?))
    }

    /// Whether every mark in this key stands in `known` too. A run that keys other files than those
    /// it began with cannot tell a failure from before its start from one that came while it ran.
    pub fn marks_stand_in(&self, known: &VerdictKey) -> bool {
        let known = marked(known);
        marked(self).iter().all(|mark| known.contains(mark))
    }
}

/// The bytes of the mark `id`.
fn text(id: &str) -> io::Result<Vec<u8>> {
    Ok(sealed::seal(&serde_json::to_vec(id)?))
}

/// Writes the mark `id` in the folder of the marks and then at `path`, beside the passes, whose folder
/// the caller has locked. Says too whether the second one was written, which only an older version of
/// fastgate misses.
pub(super) fn write(path: &Path, id: &str) -> io::Result<(Landed, bool)> {
    #[cfg(test)]
    crate::maintenance::full::refuse()?;
    let bytes = text(id)?;
    let own = step("mark", || atomic::land(&own(path), &bytes));
    let beside = automatic::write(path, &bytes).is_ok();
    Ok((own.map_err(io::Error::other)?, beside))
}

/// The name of the mark that `hash` stands for.
pub(super) fn file_name(hash: &str) -> String {
    format!("{PASS}{hash}.json")
}

/// The part of the name of the mark at `path` that tells it from every other one.
pub(super) fn hash_of(path: &Path) -> &str {
    let name = path.file_stem().and_then(|name| name.to_str());
    name.and_then(|name| name.strip_prefix(PASS))
        .unwrap_or_default()
}

/// What a key holds of the marks `ids` behind `word`: nothing when there is none, and `word` alone when
/// one of them cannot be read.
fn said(word: &str, mut ids: Vec<String>) -> String {
    ids.sort();
    ids.dedup();
    match ids.first() {
        None => String::new(),
        Some(first) if first.is_empty() => word.to_owned(),
        Some(_) => format!("{word}{}", ids.join(AND)),
    }
}

/// `selector` with the mark `id` behind `word`, in the place of that word's mark and of those that
/// stand after it.
fn renewed(selector: &str, word: &str, id: &str) -> String {
    let known = selector.find(word).unwrap_or(selector.len());
    format!("{}{word}{id}", &selector[..known])
}

/// Makes `keys` those of a pass made after the mark `id`. `word` is what stands before such a mark in
/// a key.
fn renew<'k>(keys: impl IntoIterator<Item = &'k mut VerdictKey>, word: &str, id: &str) {
    for key in keys {
        key.selector = renewed(&key.selector, word, id);
    }
}

/// The marks in `key`, each with its word. What stands before them holds no space.
fn marked(key: &VerdictKey) -> Vec<&str> {
    let mut at: Vec<_> = WORDS
        .iter()
        .filter_map(|word| key.selector.find(word))
        .collect();
    at.push(key.selector.len());
    at.windows(2)
        .map(|ends| &key.selector[ends[0]..ends[1]])
        .collect()
}

/// Whether each of `marks`, as a key holds them, could be read.
fn all_read(marks: &[&str]) -> bool {
    !marks.iter().any(|mark| WORDS.contains(mark))
}

/// A mark of the run `id` that no other mark equals, not even another one of the same run. An
/// equal one would bring back the passes that a mark between the two had ended.
pub(super) fn unique(id: &str) -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let next = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("{id}-{}-{next}", std::process::id())
}

/// Such a mark for a failure.
pub(super) fn red(id: &str) -> String {
    format!("{}{RED}", unique(id))
}

/// The mark at `path`, which is empty when it cannot be read. `None` when there is none.
fn mark_id(path: &Path) -> Option<String> {
    match read(path) {
        Stored::Nothing => None,
        Stored::Kept(id) => Some(id),
        Stored::Unreadable => Some(String::new()),
    }
}
