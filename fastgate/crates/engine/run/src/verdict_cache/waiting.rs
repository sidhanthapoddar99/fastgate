//! What a step that runs for one target finds, for the other targets of the run that need it too
//! and wait for their turn. A pass of such a target may rest only on what the step saw.

use super::snapshot::Snapshot;
use super::unsettled::{Look, Unrested};
use super::{Asked, Run, unsettled};
use fastgate_workspace::config::RunKind;
use std::collections::BTreeMap;

/// The last look at a waiting target, before the step or right after it, or why no pass of the
/// target can rest on the steps that ran.
pub(super) type Seen = Result<Look, Unrested>;

impl Run<'_> {
    /// Whether `target` waits: this process did not look at it for its own turn yet.
    pub(crate) fn waits(&self, target: &str) -> bool {
        !self.audit && !self.looked.contains(target)
    }

    /// Looks at each of `waiting` before a step that it needs starts for another target.
    pub(crate) fn look_before_step(&mut self, waiting: &[Asked]) {
        let new = |(name, ..): &&Asked| self.waits(name) && !self.seen.contains_key(name);
        let new: Vec<Asked> = waiting.iter().filter(new).cloned().collect();
        let found = self.look_at(new, |_, _, _| ());
        self.seen.extend(found);
    }

    /// Looks at each of `waiting` again, now that the step has ended. As for the target that the
    /// step ran for, no pass can rest on it when a file that it may have read moved meanwhile.
    ///
    /// The build that a waiting target shares with others comes after every step that it needs, so it
    /// starts from this look, and what the step wrote is no change since then.
    pub(crate) fn look_past_step(&mut self, waiting: Vec<Asked>) {
        let above: BTreeMap<_, _> = (waiting.iter())
            .map(|(name, _, above)| (name.clone(), above.clone()))
            .collect();
        for (name, now) in self.look_at(waiting, Self::builds_from) {
            if !self.waits(&name) {
                continue;
            }
            let seen = match (self.seen.remove(&name), now) {
                (Some(Ok(before)), Ok(now)) => self
                    .rests((&name, &above[&name]), (&before, &now), true)
                    .map(|()| now),
                (Some(Err(why)), _) | (_, Err(why)) => Err(why),
                (None, Ok(_)) => Err("the run did not look at it before its recipe".into()),
            };
            self.seen.insert(name, seen);
        }
    }

    /// Lets `target`, which this process just looked at, store no pass when what its steps saw
    /// is not what is there now.
    pub(super) fn rest_on_steps(&mut self, target: &str) {
        let Some(seen) = self.seen.remove(target) else {
            return;
        };
        let Some(pending) = self.pending.get(target) else {
            return;
        };
        let now = pending.before.look();
        let above = self.above.get(target).map_or(&[][..], Vec::as_slice);
        let same = seen.and_then(|seen| self.rests((target, above), (&seen, &now), false));
        if let Err(unrested) = same {
            self.pending.remove(target);
            if let Some(path) = &unrested.changed {
                self.wrong.push(unsettled::may_not_fit(path));
                self.wrong.dedup();
            }
            self.refuse(target, unrested.why);
        }
    }

    /// The key of the look that a build which `target` shares starts from.
    pub(super) fn build_start(&self, target: &str) -> Option<&str> {
        let past = self.past_steps.get(target);
        let start = past.or_else(|| self.starting_snapshots.get(target));
        start.map(String::as_str)
    }

    fn builds_from(&mut self, target: &str, now: &Snapshot) {
        // Only Rust targets share a build.
        if matches!(self.loaded.config.runs[target].kind, RunKind::Rust(_)) {
            let folders = now.inputs().folder_stamp_rows();
            self.start_folders.insert(target.to_owned(), folders);
            let key = now.key().to_owned();
            self.past_steps.insert(target.to_owned(), key);
        }
    }

    /// Looks at each of `asked` and tells `keep` of each look that succeeds.
    fn look_at(
        &mut self,
        asked: Vec<Asked>,
        keep: impl Fn(&mut Self, &str, &Snapshot),
    ) -> BTreeMap<String, Seen> {
        let mut found = BTreeMap::new();
        if asked.is_empty() {
            return found;
        }
        self.of_parts(asked, |run, jobs| {
            let listing = run.moment(jobs, false);
            let jobs = run.prepare_jobs(jobs);
            let taken = match listing {
                Ok(listing) => run.take(&jobs, &listing, false),
                Err(why) => jobs.iter().map(|_| Err(why.clone())).collect(),
            };
            let named = jobs.into_iter().zip(taken);
            found.extend(named.map(|(job, now)| {
                let seen = now.map(|now| {
                    keep(run, &job.target, &now);
                    now.look()
                });
                (job.target, seen.map_err(|why| why.0.into()))
            }));
            BTreeMap::new()
        });
        found
    }
}
