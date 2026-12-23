//! What the run finds of the ignored files right after the steps of a target, for the pass of a
//! target behind a step that does not say what it reads.

use super::{Asked, Reused, Run};
use fastgate_cache::files::ignored::Ignored;
use std::sync::Arc;

/// The content of the ignored files that a target does not count anyway, or why nobody knows it.
pub type Content = Result<String, String>;

/// Why a target has no look after its steps, unless that look itself says why.
const NO_LOOK: &str = "The run did not look at the ignored files right after the steps";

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
}

impl Run<'_> {
    /// Looks at each of `asked` right after the steps before it ran. What a step may have read
    /// counts for the target from here on as this look finds it, or no pass can rest on it. A
    /// target that this process has already run or answered is left out.
    pub fn look_after_steps(&mut self, mut asked: Vec<Asked>) {
        asked.retain(|(name, ..)| !self.looked.contains(name) || self.pending.contains_key(name));
        if asked.is_empty() {
            return;
        }
        let names: Vec<String> = asked.iter().map(|(name, ..)| name.clone()).collect();
        for name in &names {
            self.after_steps.remove(name);
        }
        self.of_parts(asked, |run, jobs| run.digests(jobs, true));
        for name in names {
            let unseen = || IgnoredLook::told(Err(NO_LOOK.to_owned()));
            self.after_steps.entry(name).or_insert_with(unseen);
        }
    }

    /// The content that [`Self::look_after_steps`] found for `target`, for another process.
    pub fn told_after_steps(&mut self, target: &str) -> Option<Content> {
        self.after_steps.remove(target).map(|found| found.content)
    }

    /// Takes what [`Self::told_after_steps`] gave in the process that ran the steps, if anything.
    pub fn tell_after_steps(&mut self, target: &str, content: Option<Content>) {
        let content = content.unwrap_or_else(|| Err(NO_LOOK.to_owned()));
        self.after_steps
            .insert(target.to_owned(), IgnoredLook::told(content));
    }

    /// The pass of `target` that matches once its steps have run, as in a new checkout, where they
    /// make what the pass rests on. When none does, the target runs from this later look, or from
    /// its first one when a listed file changed in between: a step may have read what it held, and
    /// the look after the run then refuses the pass.
    pub(crate) fn look_up_after_steps(&mut self, target: &str) -> Option<Reused> {
        let after = self.after_steps.get(target)?;
        let before = &self.pending.get(target)?.before;
        let known = before.inputs().whole().ignored();
        if before.unsaid.as_ref()?.rests_on(after, known) {
            return None;
        }
        let first = self.pending.remove(target)?;
        let noted = self.decisions.remove(target);
        let asked = [(target.to_owned(), first.launched.clone())];
        let reused = self.decide_all(&asked).reused.remove(target);
        if let Some(now) = self.pending.get(target) {
            let (was, now) = (first.before.inputs(), now.before.inputs());
            if !was.same_but_ignored(now, &self.loaded.root) {
                self.pending.insert(target.to_owned(), first);
                self.decisions
                    .extend(noted.map(|noted| (target.to_owned(), noted)));
            }
        }
        reused
    }
}
