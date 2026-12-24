//! The marks that end passes: of the last end of all passes of a target, of its last failure over one
//! state of its files, and of its last start. Each is a small file beside the passes, and stands in
//! the key of every pass that is made after it. So a pass from before a mark has a key that no look
//! makes any more.

use super::super::{Results, Stored, VerdictKey, checkout_id, read, sealed};
use super::lookup::verify_artifacts;
use super::record::{Receipt, publish};
use super::{PassKeys, Passes, Within};
use crate::declared::Stamps;
use crate::maintenance::{LockMode, automatic, with_ordinary};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

/// What stands in a key's selector before the mark of the last end of all passes, before that of a
/// failure, and before that of a start, in this order.
const WORDS: [&str; 3] = [ENDED, SINCE, STARTED];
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
        let suffix = self.marks(failed).concat();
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
    pub fn start<'k>(
        &self,
        keys: impl IntoIterator<Item = &'k mut VerdictKey>,
        failed: &VerdictKey,
        within: Within,
    ) {
        let start = unique(self.run);
        if within == Within::Checkout {
            self.store.mark(&self.started(failed), &start);
            return renew(keys, STARTED, &start);
        }
        // No failure comes between the look at the last mark and this one.
        let failure = self.store.failure(failed);
        let was_red = with_ordinary(&failure, LockMode::Exclusive, |path| {
            let was_red = self.failed_here(failed);
            if !was_red {
                let _ = write(path, &start);
            }
            was_red
        });
        if !was_red.unwrap_or(false) {
            renew(keys, SINCE, &start);
        }
    }

    /// Marks a red end over the files of `failed`. The target's passes for other files stay. A store
    /// that cannot be written to keeps the passes of these too, and stores no other either.
    pub fn fail(&self, failed: &VerdictKey) {
        self.store.mark(&self.store.failure(failed), &red(self.run));
    }

    /// Marks a red end of a run that looked its passes up at the time `looked`. The pass of each of
    /// `moved` rests on a file beside its key that was another one by then, such as a system's
    /// header, and while it still is, the failure says nothing of that pass and it stays: it is
    /// right again when that file is put back. One whose file is back already is over the files of
    /// this failure. One that another failure or start has ended since stays ended, and so does one
    /// that a run stored since the look.
    pub fn fail_beside(&self, failed: &VerdictKey, moved: &[VerdictKey], looked: SystemTime) {
        // A file can be long to read, so nobody waits for the lock meanwhile.
        let apart: Vec<_> = moved
            .iter()
            .filter_map(|key| Some((key, self.store.receipt(&key.selector)?)))
            .filter(|(_, pass)| pass.saved < looked && rests_on_others(self.root, pass))
            .collect();
        if apart.is_empty() {
            return self.fail(failed);
        }
        let id = red(self.run);
        // No other mark comes between the look at the last one and this one.
        let failure = self.store.failure(failed);
        let _ = with_ordinary(&failure, LockMode::Exclusive, |path| {
            let standing = apart.into_iter();
            let kept: Vec<_> = standing
                .filter(|(pass, _)| self.stands(PassKeys { pass, failed }))
                .collect();
            if write(path, &id).is_err() {
                return;
            }
            for (key, mut pass) in kept {
                pass.selector = renewed(&key.selector, SINCE, &id);
                let entry = self.store.entry(&pass.selector);
                // A pass that cannot be written again is lost, as after any other failure.
                if let Some(name) = entry.file_name() {
                    let _ = publish(&path.with_file_name(name), pass);
                }
            }
        });
    }

    /// Whether no failure, no other start and no end of all passes came since the key of the pass
    /// was made. A mark that cannot be read says no.
    pub(super) fn stands(&self, keys: PassKeys<'_>) -> bool {
        let marks = self.marks(keys.failed);
        let unread = marks.iter().any(|mark| WORDS.contains(&mark.as_str()));
        !unread && marked(keys.pass).concat() == marks.concat()
    }

    /// Whether the last failure or start over the files of `failed` is a failure of this run.
    pub(super) fn failed_here(&self, failed: &VerdictKey) -> bool {
        mark_id(&self.store.failure(failed))
            .is_some_and(|mark| mark.starts_with(&format!("{}-", self.run)) && mark.ends_with(RED))
    }

    /// What a key says of the last end of all the target's passes, of the last failure and of the
    /// last start, each empty when there is none.
    fn marks(&self, failed: &VerdictKey) -> [String; 3] {
        let said = |(word, path): (&str, PathBuf)| {
            let id = mark_id(&path);
            id.map_or_else(String::new, |id| format!("{word}{id}"))
        };
        [
            (ENDED, self.store.ended(&failed.target)),
            (SINCE, self.store.failure(failed)),
            (STARTED, self.started(failed)),
        ]
        .map(said)
    }

    fn started(&self, failed: &VerdictKey) -> PathBuf {
        let checkout = checkout_id(self.root);
        let selector = &failed.selector;
        self.store
            .entry(&format!("{selector} started in {checkout}"))
    }
}

impl Results {
    /// Marks the end of every pass of `target`, also of those that a run under way would store.
    pub(super) fn end_all(&self, target: &str, run: &str) {
        self.mark(&self.ended(target), &unique(run));
    }

    fn mark(&self, path: &Path, id: &str) {
        let _ = with_ordinary(path, LockMode::Shared, |path| write(path, id));
    }

    fn ended(&self, target: &str) -> PathBuf {
        self.entry(&format!("{target} ended"))
    }

    fn failure(&self, failed: &VerdictKey) -> PathBuf {
        self.entry(&format!("{} failed", failed.selector))
    }
}

impl VerdictKey {
    /// Whether every mark in this key stands in `known` too. A run that keys other files than those
    /// it began with cannot tell a failure from before its start from one that came while it ran.
    pub fn marks_stand_in(&self, known: &VerdictKey) -> bool {
        let known = marked(known);
        marked(self).iter().all(|mark| known.contains(mark))
    }
}

/// Whether a file beside the key of `pass` was read just now and is another one than it had.
fn rests_on_others(root: &Path, pass: &Receipt) -> bool {
    verify_artifacts(root, &Stamps::default(), pass.artifacts.clone())
        .is_err_and(|refusal| refusal.differs)
}

/// Writes the mark `id` at `path`, whose folder the caller has locked.
fn write(path: &Path, id: &str) -> io::Result<()> {
    let bytes = sealed::seal(&serde_json::to_vec(id)?);
    automatic::write(path, &bytes)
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
