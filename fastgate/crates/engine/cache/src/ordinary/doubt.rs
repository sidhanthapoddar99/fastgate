//! What a target loses when a fresh run of a stored pass gives another result: first every pass it
//! has, and the second time within a month its reuse, because one red run can be a flaky test and
//! two say that something decides the result that no key holds.

use super::lookup::verify_artifacts;
use super::verdict::{Owned, owned, purge};
use super::{Attempt, Receipt, Results, Stored, VerdictKey, publish, read, unavailable};
use crate::Unkeyable;
use crate::declared::Stamps;
use crate::maintenance::{LockMode, record_disable_locked, with_ordinary};
use fastgate_base::fs::atomic;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};
use std::{fs, io};

/// How long a target's first wrong pass is remembered, and how long a target that had two reuses
/// nothing. A person may have fixed the cause by then.
const MEMORY: Duration = Duration::from_secs(30 * 86_400);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Distrust {
    /// Every stored pass of the target is gone, and the next one counts again.
    Dropped,
    /// It was the second time, so the target reuses nothing for a month.
    Off,
}

impl Results {
    /// Deletes every stored pass of `target`, because its files moved during a run, and remembers
    /// that they do. It says nothing against the passes.
    pub fn forget_verdicts(&self, target: &str) -> Result<(), Unkeyable> {
        self.purge(target, |marker| {
            atomic::write_unflushed(&beside(marker, "moved-")?, b"").map_err(io::Error::other)
        })
    }

    /// Ends every pass of `target`, because the run `id` failed over files that nobody knows any
    /// more: those that are stored, and those that a run under way in any checkout would store.
    pub fn end_verdicts(&self, target: &str, id: &str) -> Result<(), Unkeyable> {
        // The mark comes first: a pass that such a run stores later has a key that no look makes.
        self.mark(&self.ended(target), &unique(id));
        self.purge(target, |_| Ok(()))
    }

    fn purge(&self, target: &str, also: impl Fn(&Path) -> io::Result<()>) -> Result<(), Unkeyable> {
        let known = owned(&self.folder, target, &Owned::new()).map_err(unavailable)?;
        let end = |marker: &Path| {
            let folder = marker.parent().ok_or(io::ErrorKind::InvalidInput)?;
            purge(folder, target, &known)?;
            also(marker)
        };
        with_ordinary(&self.disabled(target), LockMode::Exclusive, end)
            .and_then(|done: io::Result<()>| done)
            .map_err(unavailable)
    }

    /// Remembers that the run `id` failed over the files of `key`, beside the passes and for as
    /// long. The target's passes for other files stay. A store that cannot be written to keeps
    /// the passes of these too, and stores no other either.
    pub fn remember_failure(&self, key: &VerdictKey, id: &str) {
        self.mark(&self.failure(key), &red(id));
    }

    /// Whether the last failure or start over the files of `key` is a failure of the run `id`.
    pub fn failed_in(&self, key: &VerdictKey, id: &str) -> bool {
        mark_id(&self.failure(key))
            .is_some_and(|mark| mark.starts_with(&format!("{id}-")) && mark.ends_with(RED))
    }

    /// Remembers that the run `id` starts, in the checkout at `root`, the target whose failures
    /// `failed` remembers. No earlier pass of that checkout answers any more, and `keys` are from
    /// now on those of a pass that this very start makes. A failure they already count stays in
    /// them, so one that came since then still ends that pass.
    pub fn remember_start<'k>(
        &self,
        keys: impl IntoIterator<Item = &'k mut VerdictKey>,
        (failed, root): (&VerdictKey, &Path),
        id: &str,
    ) {
        let id = unique(id);
        self.mark(&self.start(failed, root), &id);
        renew(keys, STARTED, &id);
    }

    /// Does the same for a target whose passes every checkout with the same files shares: no
    /// earlier pass that `failed` can end answers in any of them. A failure of the same run stands:
    /// the start leaves its mark, so [`Self::failed_in`] still tells of it.
    pub fn remember_shared_start<'k>(
        &self,
        keys: impl IntoIterator<Item = &'k mut VerdictKey>,
        failed: &VerdictKey,
        id: &str,
    ) {
        let start = unique(id);
        // No failure comes between the look at the last mark and this one.
        let was_red = with_ordinary(&self.failure(failed), LockMode::Exclusive, |path| {
            let was_red = self.failed_in(failed, id);
            if !was_red {
                let _ = write_mark(path, &start);
            }
            was_red
        });
        if !was_red.unwrap_or(false) {
            renew(keys, SINCE, &start);
        }
    }

    fn mark(&self, path: &Path, id: &str) {
        let _ = with_ordinary(path, LockMode::Shared, |path| write_mark(path, id));
    }

    /// Remembers a failure of a run that looked its passes up at the time `looked`. The pass of each
    /// of `moved` rests on a file beside its key that was another one by then, such as a system's
    /// header, and while it still is, the failure says nothing of that pass and it stays: it is
    /// right again when that file is put back. One whose file is back already is over the files of
    /// this failure. One that another failure or start has ended since stays ended, and so does one
    /// that a run stored since the look.
    pub fn remember_failure_beside(
        &self,
        moved: &[VerdictKey],
        failed: &VerdictKey,
        (root, looked): (&Path, SystemTime),
        id: &str,
    ) {
        // A file can be long to read, so nobody waits for the lock meanwhile.
        let apart: Vec<_> = moved
            .iter()
            .filter_map(|key| Some((key, self.receipt(&key.selector)?)))
            .filter(|(_, pass)| pass.saved < looked && rests_on_others(root, pass))
            .collect();
        if apart.is_empty() {
            return self.remember_failure(failed, id);
        }
        let id = red(id);
        // No other mark comes between the look at the last one and this one.
        let _ = with_ordinary(&self.failure(failed), LockMode::Exclusive, |path| {
            let standing = apart.into_iter();
            let kept: Vec<_> = standing
                .filter(|(key, _)| self.same_failure(key, failed, root))
                .collect();
            if write_mark(path, &id).is_err() {
                return;
            }
            for (key, mut pass) in kept {
                pass.selector = renewed(&key.selector, SINCE, &id);
                let entry = self.entry(&pass.selector);
                // A pass that cannot be written again is lost, as after any other failure.
                if let Some(name) = entry.file_name() {
                    let _ = publish(&path.with_file_name(name), pass);
                }
            }
        });
    }

    /// Makes each key find no pass from before the last failure that `failed` remembers, over the
    /// same files, nor from before the target's last start in the checkout at `root`. The failure
    /// can be one of another part or another build, and still lie in what the keys are for.
    pub fn since_failure<'k>(
        &self,
        keys: impl IntoIterator<Item = &'k mut VerdictKey>,
        failed: &VerdictKey,
        root: &Path,
    ) {
        let suffix = self.marks(failed, root).concat();
        for key in keys {
            key.selector.push_str(&suffix);
        }
    }

    /// What a key says of the last end of all the target's passes, of the last failure and of the
    /// last start, each empty when there is none.
    fn marks(&self, failed: &VerdictKey, root: &Path) -> [String; 3] {
        let said = |(word, path): (&str, PathBuf)| {
            let id = mark_id(&path);
            id.map_or_else(String::new, |id| format!("{word}{id}"))
        };
        [
            (ENDED, self.ended(&failed.target)),
            (SINCE, self.failure(failed)),
            (STARTED, self.start(failed, root)),
        ]
        .map(said)
    }

    /// Whether no failure, no other start and no end of all passes came since `key` was made, so
    /// that a pass under it may be stored or answer. A mark that cannot be read says no.
    pub fn same_failure(&self, key: &VerdictKey, failed: &VerdictKey, root: &Path) -> bool {
        let marks = self.marks(failed, root);
        let unread = marks.iter().any(|mark| WORDS.contains(&mark.as_str()));
        !unread && marked(key).concat() == marks.concat()
    }

    /// Whether every mark in `key` stands in `known` too. A run that keys other files than those it
    /// began with cannot tell a failure from before its start from one that came while it ran.
    pub fn knows_marks(&self, known: &VerdictKey, key: &VerdictKey) -> bool {
        let known = marked(known);
        marked(key).iter().all(|mark| known.contains(mark))
    }

    fn ended(&self, target: &str) -> PathBuf {
        self.entry(&format!("{target} ended"))
    }

    fn failure(&self, key: &VerdictKey) -> PathBuf {
        self.entry(&format!("{} failed", key.selector))
    }

    fn start(&self, failed: &VerdictKey, root: &Path) -> PathBuf {
        let checkout = super::checkout_id(root);
        self.entry(&format!("{} started in {checkout}", failed.selector))
    }

    /// Whether the files of `target` moved during a run of the last month.
    pub fn files_move(&self, target: &str) -> bool {
        beside(&self.disabled(target), "moved-").is_ok_and(|mark| remembered(&mark))
    }

    /// Deletes every stored pass of the attempt's target, because a fresh run of one of them, over
    /// the same files throughout, gave another result.
    pub fn distrust_verdict(&self, attempt: &Attempt, reason: &str) -> Result<Distrust, Unkeyable> {
        attempt.check_store(self)?;
        let known = owned(&self.folder, &attempt.target, &Owned::new()).map_err(unavailable)?;
        let distrust = |marker: &Path| {
            let folder = marker.parent().ok_or(io::ErrorKind::InvalidInput)?;
            purge(folder, &attempt.target, &known)?;
            let doubt = beside(marker, "doubted-")?;
            if !remembered(&doubt) {
                atomic::write_unflushed(&doubt, reason.as_bytes()).map_err(io::Error::other)?;
                return Ok(Distrust::Dropped);
            }
            if marker.exists() && !remembered(marker) {
                fs::remove_file(marker)?;
            }
            record_disable_locked(marker, Some(&attempt.target), reason)?;
            Ok(Distrust::Off)
        };
        with_ordinary(&attempt.marker, LockMode::Exclusive, distrust)
            .and_then(|done: io::Result<Distrust>| done)
            .map_err(unavailable)
    }
}

/// What stands in a key's selector before the mark of the last end of all passes, before that of a
/// failure, and before that of a start, in this order.
const WORDS: [&str; 3] = [ENDED, SINCE, STARTED];
/// What a mark of a failure ends with.
const RED: &str = "-red";
const ENDED: &str = " ended ";
const SINCE: &str = " since ";
const STARTED: &str = " started ";

/// Whether a file beside the key of `pass` was read just now and is another one than it had.
fn rests_on_others(root: &Path, pass: &Receipt) -> bool {
    verify_artifacts(root, &Stamps::default(), pass.artifacts.clone())
        .is_err_and(|refusal| refusal.differs)
}

/// Writes the mark `id` at `path`, whose folder the caller has locked.
fn write_mark(path: &Path, id: &str) -> io::Result<()> {
    let bytes = super::sealed::seal(&serde_json::to_vec(id)?);
    crate::maintenance::automatic::write(path, &bytes)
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

/// A mark of the run `id` that no other mark equals, not even another one of the same run. An
/// equal one would bring back the passes that a mark between the two had ended.
fn unique(id: &str) -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let next = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("{id}-{}-{next}", std::process::id())
}

/// Such a mark for a failure.
fn red(id: &str) -> String {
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

/// The file of the same target as `marker` whose name begins with `kind`.
fn beside(marker: &Path, kind: &str) -> io::Result<PathBuf> {
    let name = marker.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let name = name.to_string_lossy().replacen("disabled-", kind, 1);
    Ok(marker.with_file_name(name))
}

/// Whether the marker at `path` is there and still counts. One whose age cannot be read does.
pub(crate) fn remembered(path: &Path) -> bool {
    match fs::symlink_metadata(path) {
        Ok(entry) => {
            let age = entry.modified().ok().and_then(|at| at.elapsed().ok());
            age.is_none_or(|age| age < MEMORY)
        }
        Err(why) => why.kind() != io::ErrorKind::NotFound,
    }
}
