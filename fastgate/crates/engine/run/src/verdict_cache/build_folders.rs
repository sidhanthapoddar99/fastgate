//! The build folders that a run's tools write, made before the run's starting look.
//!
//! A pass holds the stamp of each folder that holds a declared read, because a file that is made,
//! read and removed while the commands run shows nowhere else. In a new checkout the first build
//! makes its own folder, which moves the stamp of the folder it is in, and every target that reads
//! something there would lose its pass. So the run makes the folder itself and then looks again.
//! Every name made after that look still counts, so nothing that a command does is let through.

use super::Run;
use super::boundary::Watch;
use super::decide::Decided;
use super::snapshot::{Snapshot, handoff};
use fastgate_cache::outputs::resolved;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

type Asked = [(String, BTreeMap<String, String>)];

/// Those of the folders `named` by a target's build tool that are really below the resolved
/// checkout `root`, whatever links or `..` their names hold, and not there yet. Any other folder
/// holds no stamp that making it would move, so making it is left to the build.
pub(super) fn absent(named: &[PathBuf], root: &Path) -> Vec<PathBuf> {
    let gone = |folder: &PathBuf| {
        let found = folder.symlink_metadata();
        found.is_err_and(|why| fastgate_base::fs::file::is_absent(&why))
    };
    let named = named.iter().filter_map(|folder| resolved(folder));
    named
        .filter(|folder| folder.starts_with(root) && gone(folder))
        .collect()
}

impl Run<'_> {
    /// Keeps which build folders the look at `target` found missing.
    pub(super) fn note_unbuilt(&mut self, target: &str, before: &Snapshot) {
        if before.unbuilt.is_empty() {
            self.unbuilt.remove(target);
        } else {
            self.unbuilt
                .insert(target.to_owned(), before.unbuilt.clone());
        }
    }

    /// Makes the missing build folders of the targets in `asked` that `decided` left to run, then
    /// looks at all of them again, so what they start from holds the new folders. Only a run asks
    /// this, and only until its first command: later the build makes its own folder, as it would
    /// have, so one that never starts moves no stamp of a target that ran before it. It costs
    /// nothing when no folder is missing.
    pub(super) fn make_build_folders(&mut self, asked: &Asked, decided: &mut Decided) {
        let mut unbuilt = std::mem::take(&mut self.unbuilt);
        if !self.makes_build_folders {
            return;
        }
        let mut made = false;
        for (target, _) in asked {
            if decided.reused.contains_key(target) {
                continue;
            }
            for folder in unbuilt.remove(target).unwrap_or_default() {
                // A folder made just now can be what a link on this path waited for, so ask again
                // where the path leads. The build itself says why a folder cannot be made.
                made |= resolved(&folder).is_some_and(|now| now == folder)
                    && std::fs::create_dir_all(folder).is_ok();
            }
        }
        if !made {
            return;
        }
        let _timer = fastgate_base::trace::span("cache_look_after_build_folders");
        let Ok(listing) = self.moment(asked) else {
            return;
        };
        let jobs = self.prepare_jobs(asked);
        let first = self.take_preparation();
        let taken = self.take(&jobs, &listing);
        self.unbuilt.clear();
        self.keep_moved(first);
        for (job, now) in jobs.iter().zip(taken) {
            if let Ok(now) = now {
                self.start_from(&job.target, now, &mut decided.snapshots);
            }
        }
    }

    /// The starting snapshot of each of `asked`, taken once their build folders are there. Nothing
    /// is known yet of which of them reuse a pass.
    pub(super) fn starting_looks(&mut self, asked: &Asked) -> BTreeMap<String, String> {
        let mut decided = Decided {
            snapshots: self.snapshots(asked),
            ..Decided::default()
        };
        self.make_build_folders(asked, &mut decided);
        decided.snapshots
    }

    /// Replaces the look that `target` starts from with `now`. The key of a target that runs comes
    /// from its first look. When an input moved since, that look stays, and the look after the
    /// commands refuses the pass. The watch is planned again, because an ignored file that the key
    /// leaves out may be new in `now`.
    fn start_from(
        &mut self,
        target: &str,
        now: Snapshot,
        snapshots: &mut BTreeMap<String, String>,
    ) {
        let first = snapshots.get(target);
        if first.is_none_or(|first| handoff(first) != handoff(now.key())) {
            return;
        }
        self.start_folders.remove(target);
        self.note_start(target, &now, snapshots);
        if let Some(mut pending) = self.pending.remove(target) {
            pending.before = now;
            pending.watch = Watch::Idle;
            self.plan_watch(target, &mut pending);
            self.pending.insert(target.to_owned(), pending);
        }
    }
}
