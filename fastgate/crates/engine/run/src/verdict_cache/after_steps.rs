//! What the run finds of the ignored files right after the steps of a target, for the pass of a
//! target behind a step that does not say what it reads.

use super::snapshot::Snapshot;
use super::unsettled::{Look, Unrested};
use super::{Asked, Pending, Reused, Run, around};
use fastgate_cache::files::ignored::Ignored;
use std::sync::Arc;

/// The content of the ignored files that a target does not count anyway, or why nobody knows it.
pub type Content = Result<String, String>;

fn unseen() -> Content {
    Err("The run did not look at the ignored files right after the steps".to_owned())
}

/// What one look found of the ignored files that a target counts for its steps alone.
#[derive(Clone)]
pub(super) struct IgnoredLook {
    pub(super) content: Content,
    /// Every ignored file with that content. `None` when this process did not see them so.
    pub(super) ignored: Option<Arc<Ignored>>,
}

impl IgnoredLook {
    /// What the look of another process found, or why there was none.
    pub(super) fn told(content: Content) -> Self {
        Self {
            content,
            ignored: None,
        }
    }

    /// This look, for a target that counts the ignored files `known` anyway.
    pub(super) fn beyond(&self, known: &Ignored) -> Self {
        let all = self.ignored.as_ref();
        all.map_or_else(|| self.clone(), |all| Self::of(all, known))
    }

    /// The look that found `all`, for a target that counts the ignored files `known` anyway.
    pub(super) fn of(all: &Arc<Ignored>, known: &Ignored) -> Self {
        Self {
            content: Ok(fastgate_base::hex::encode(all.beyond(known))),
            ignored: Some(Arc::clone(all)),
        }
    }
}

/// Where a target itself starts. From there on no step runs, so what the `outputs` of its steps
/// name moves only when the target or a stranger writes it.
pub(super) enum Start {
    /// At the look that keys it.
    Looked,
    /// A step ran after that look, and nobody has looked since.
    Behind,
    /// At this later look.
    Found(Box<Snapshot>),
}

impl Start {
    /// The look where the target started, with `keyed` the one that keys it.
    pub(super) fn of<'s>(&'s self, keyed: &'s Snapshot) -> &'s Snapshot {
        match self {
            Self::Found(start) => start,
            Self::Looked | Self::Behind => keyed,
        }
    }
}

impl Run<'_> {
    /// Remembers that the step named `ran` ended, for each target that was looked at before it.
    pub(crate) fn step_ran(&mut self, ran: &str) {
        let config = &self.loaded.config;
        for (target, pending) in &mut self.pending {
            let above = self.above.get(target).map_or(&[][..], Vec::as_slice);
            let steps = around::steps(config, above, &config.runs[target]);
            if steps.iter().any(|(name, _)| *name == ran) {
                pending.start = Start::Behind;
            }
        }
    }

    /// Looks at `target` once its steps ran after the look that keys it. A step that names no
    /// `outputs` and moved no name in a folder left nothing that the first look does not know.
    fn look_at_start(&mut self, target: &str) {
        let behind = |pending: &Pending| matches!(pending.start, Start::Behind);
        if !self.pending.get(target).is_some_and(behind) {
            return;
        }
        let above = self.above.get(target).map_or(&[][..], Vec::as_slice);
        let config = &self.loaded.config;
        let steps = around::steps(config, above, &config.runs[target]);
        if steps.iter().any(|(_, step)| !step.outputs.is_empty()) || self.names_moved(target) {
            self.look_again(target);
        }
    }

    /// Looks at `target` again when the commands of its resources moved a name in a folder. They run
    /// after its steps, right before it starts.
    pub(crate) fn resources_ready(&mut self, target: &str) {
        if self.names_moved(target) {
            self.look_again(target);
        }
    }

    /// Whether a name came or went in a folder of the checkout since the last look at `target`,
    /// where a watch can tell what its tests read.
    fn names_moved(&self, target: &str) -> bool {
        let Some(pending) = self.pending.get(target) else {
            return false;
        };
        let last = pending.start.of(&pending.before);
        let whole = last.inputs().whole();
        fastgate_reuse::observe::AVAILABLE && !self.audit && whole.names_moved_since(last.looked)
    }

    /// Looks at `target` where it starts, and plans its watch again: the key leaves out an ignored
    /// file that a command before it made new, as it does one that was there before, so only the
    /// watch can learn that a test read it.
    ///
    /// Another program may write between this look and the start of the watch. In a folder that the
    /// plan has, the watch sees the test read what was written, and the pass holds those bytes. An
    /// entry that comes new after this look is in no plan, as one that comes while the test runs.
    fn look_again(&mut self, target: &str) {
        let Some(pending) = self.pending.get(target) else {
            return;
        };
        let above = self.above.get(target).map_or(&[][..], Vec::as_slice);
        let config = &self.loaded.config;
        let made = around::made(&around::steps(config, above, &config.runs[target]));
        let asked = [(target.to_owned(), pending.launched.clone())];
        let jobs = self.prepare_jobs(&asked);
        let makes = fastgate_cache::declared::maker(&self.loaded.root, &made);
        let top = self.place.repo.top.clone();
        let listing = self.moment(&asked, false);
        let found = listing.and_then(|listing| self.take(&jobs, &listing, true).remove(0));
        let Some(mut pending) = self.pending.remove(target) else {
            return;
        };
        match found {
            Ok(found) => {
                pending.start = Start::Found(Box::new(found));
                if let Ok(makes) = makes {
                    pending.learned.look_at_start(&top, makes);
                }
                self.plan_watch(target, &mut pending);
                self.pending.insert(target.to_owned(), pending);
            }
            Err(why) => self.refuse(target, why.0),
        }
    }

    /// Looks at each of `asked` right after the steps before it ran. What a step may have read
    /// counts for the target from here on as this look finds it, or no pass can rest on it. A
    /// target that this process has already run or answered is left out.
    pub fn look_after_steps(&mut self, mut asked: Vec<Asked>) {
        asked.retain(|(name, ..)| !self.looked.contains(name) || self.pending.contains_key(name));
        if asked.is_empty() {
            return;
        }
        let mut found = std::mem::take(&mut self.after_steps);
        let config = &self.loaded.config;
        let unsaid = asked
            .iter()
            .filter(|(name, _, above)| super::unsaid(config, above, &config.runs[name]));
        found.extend(unsaid.map(|(name, ..)| (name.clone(), IgnoredLook::told(unseen()))));
        self.of_parts(asked, |run, jobs| run.digests(jobs, true));
        found.append(&mut self.after_steps);
        self.after_steps = found;
    }

    /// The content that [`Self::look_after_steps`] found for `target`, for another process.
    pub fn told_after_steps(&mut self, target: &str) -> Option<Content> {
        self.after_steps.remove(target).map(|found| found.content)
    }

    /// Takes what [`Self::told_after_steps`] gave in the process that ran the steps, if anything.
    pub fn tell_after_steps(&mut self, target: &str, content: Option<Content>) {
        let content = content.unwrap_or_else(unseen);
        self.after_steps
            .insert(target.to_owned(), IgnoredLook::told(content));
    }

    /// The pass of `target` that matches once its steps have run, as in a new checkout, where they
    /// make what the pass rests on. When none does, the target runs from this later look. It stores
    /// no pass when more than ignored files changed since the first one, because a step may have
    /// read what was there.
    pub(crate) fn look_up_after_steps(&mut self, target: &str) -> Option<Reused> {
        let reused = self.look_up_left(target);
        self.look_at_start(target);
        reused.or_else(|| self.look_up_made(target))
    }

    /// The pass of `target` that matches the files as its steps made them. When none does, the
    /// target stores its own under that later look, because the files it reads are those. That holds
    /// only where nothing but the `outputs` of the steps moved since the first look: a step may have
    /// read anything else as it was before.
    fn look_up_made(&mut self, target: &str) -> Option<Reused> {
        let pending = self.pending.get(target)?;
        let Start::Found(start) = &pending.start else {
            return None;
        };
        let moved = pending.before.key() != start.key();
        if self.audit || !pending.choice.missed || !moved {
            return None;
        }
        let looks = (&pending.before.look(), &start.look());
        self.left_by_steps(target, looks).ok()?;
        self.look_up_again(target, Self::left_by_steps)
    }

    fn look_up_left(&mut self, target: &str) -> Option<Reused> {
        let after = self.after_steps.get(target)?;
        let before = &self.pending.get(target)?.before;
        let after = after.beyond(before.inputs().whole().ignored());
        if before.unsaid.as_ref()?.found.content == after.content {
            return None;
        }
        self.look_up_again(target, |run, target, looks| {
            let above = run.above.get(target).map_or(&[][..], Vec::as_slice);
            run.rests((target, above), looks, true)
        })
    }

    /// Decides `target` again as it is after its steps. It stores no pass when `rests` finds that
    /// none can rest on them, from the look before the steps and this one.
    fn look_up_again(
        &mut self,
        target: &str,
        rests: impl Fn(&Self, &str, (&Look, &Look)) -> Result<(), Unrested>,
    ) -> Option<Reused> {
        let first = self.pending.remove(target)?;
        let asked = [(target.to_owned(), first.launched)];
        let reused = self.decide_all(&asked).reused.remove(target);
        if let Some(now) = self.pending.get(target).map(|now| now.before.look())
            && let Err(unrested) = rests(self, target, (&first.before.look(), &now))
        {
            self.pending.remove(target);
            self.refuse(target, unrested.why);
        }
        reused
    }
}
