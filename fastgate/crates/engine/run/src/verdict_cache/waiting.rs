//! What a step that runs for one target finds, for the other targets of the run that need it too
//! and wait for their turn. A pass of such a target may rest only on what the step saw.

use super::{Asked, Run, around, snapshot::Snapshot};
use fastgate_cache::Unkeyable;
use fastgate_cache::declared::{Outputs, makes};
use std::collections::BTreeMap;
use std::path::Path;

/// The last look at a waiting target, before the step or right after it, or why no pass of the
/// target can rest on the steps that ran.
pub(super) type Seen = Result<Snapshot, String>;

/// A target and the steps of the `parts` target above it.
type Of<'a> = (&'a str, &'a [String]);

impl Run<'_> {
    /// Whether `target` waits: this process did not look at it for its own turn yet.
    pub(crate) fn waits(&self, target: &str) -> bool {
        !self.audit && !self.looked.contains(target)
    }

    /// Looks at each of `waiting` before a step that it needs starts for another target.
    pub(crate) fn look_before_step(&mut self, waiting: &[Asked]) {
        let new = |(name, ..): &&Asked| !self.seen.contains_key(name);
        let new: Vec<Asked> = waiting.iter().filter(new).cloned().collect();
        let found = self.look_at(new);
        self.seen.extend(found);
    }

    /// Looks at each of `waiting` again, now that the step has ended. As for the target that the
    /// step ran for, no pass can rest on it when a file that it may have read moved meanwhile.
    pub(crate) fn look_past_step(&mut self, waiting: Vec<Asked>) {
        let above: BTreeMap<_, _> = (waiting.iter())
            .map(|(name, _, above)| (name.clone(), above.clone()))
            .collect();
        for (name, now) in self.look_at(waiting) {
            let seen = match (self.seen.remove(&name), now) {
                (Some(Ok(before)), Ok(now)) => {
                    let of = (name.as_str(), &above[&name][..]);
                    self.kept_still(of, &before, &now).map(|()| now)
                }
                (Some(Err(why)), _) | (_, Err(why)) => Err(why),
                (None, Ok(_)) => Err("the run did not look at it before its step".to_owned()),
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
        let Some(now) = self.pending.get(target).map(|pending| &pending.before) else {
            return;
        };
        let above = self.above.get(target).map_or(&[][..], Vec::as_slice);
        let same = seen.and_then(|seen| self.holds_still((target, above), &seen, now));
        if let Err(why) = same {
            self.pending.remove(target);
            self.refuse(target, why);
        }
    }

    fn look_at(&mut self, asked: Vec<Asked>) -> BTreeMap<String, Seen> {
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
            found.extend(named.map(|(job, now)| (job.target, now.map_err(|why| why.0))));
            BTreeMap::new()
        });
        found
    }

    /// Whether no file that a step of `target` may have read moved while the step ran.
    fn kept_still(&self, of: Of<'_>, before: &Snapshot, now: &Snapshot) -> Result<(), String> {
        let mut steps = Outputs {
            by_steps: true,
            ..Outputs::default()
        };
        let advice = |_: &Path| None;
        let same = before.verify_unchanged(now, Some(&mut steps), self.redactor(), &advice);
        same.map_err(|why: Unkeyable| why.0)?;
        // What an ignored file holds right after a step that does not say what it reads counts for
        // the target, so the look at that moment answers for it.
        let config = &self.loaded.config;
        match around::unsaid(config, of.1, &config.runs[of.0]) {
            true => Ok(()),
            false => self.same_step_inputs(of, (before, now), true),
        }
    }

    /// Whether everything that a step of `target` may have read holds now what it held when the
    /// step had ended.
    fn holds_still(&self, of: Of<'_>, seen: &Snapshot, now: &Snapshot) -> Result<(), String> {
        let changed = |what: &str| Err(format!("{what} changed after the steps it needs had run"));
        if let Err(path) = seen.inputs().same_content(now.inputs()) {
            let shown = path.and_then(|path| self.visible_ignored(&path));
            let shown = shown.map_or_else(|| "an input".to_owned(), |path| format!("`{path}`"));
            return changed(&shown);
        }
        if seen.facts() != now.facts() {
            return changed("a tool or a package");
        }
        self.same_step_inputs(of, (seen, now), false)
    }

    /// Whether the ignored files that the steps of `target` name as their `inputs` are the same in
    /// both looks. `writes` also counts one that was written again with what it held.
    fn same_step_inputs(
        &self,
        (target, above): Of<'_>,
        (was, now): (&Snapshot, &Snapshot),
        writes: bool,
    ) -> Result<(), String> {
        let config = &self.loaded.config;
        let steps = around::steps(config, above, &config.runs[target]);
        let inputs = steps.iter().flat_map(|(_, step)| &step.inputs);
        let inputs: Vec<_> = inputs.map(around::placed).collect();
        let (top, root) = (was.files.root(), &self.loaded.root);
        let read = |path: &Path| makes(root, &inputs, &top.join(path)).unwrap_or(true);
        let (was, now) = (was.inputs().whole(), now.inputs().whole());
        match was.ignored_change(now, writes, read) {
            Some(path) => Err(format!(
                "{} changed after a step it needs had started",
                self.redactor().ignored_description(&path)
            )),
            None => Ok(()),
        }
    }
}
