//! What the run finds of the ignored files right after the steps of a target, for the pass of a
//! target behind a step that does not say what it reads.

use super::{Asked, Reused, Run};
use fastgate_cache::declared::Outputs;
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

impl Run<'_> {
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
        let after = self.after_steps.get(target)?;
        let before = &self.pending.get(target)?.before;
        let after = after.beyond(before.inputs().whole().ignored());
        if before.unsaid.as_ref()?.found.content == after.content {
            return None;
        }
        let first = self.pending.remove(target)?;
        // The later look then tells what moved since the first one, not since one in between.
        self.files = Some(Arc::clone(&first.before.files));
        let asked = [(target.to_owned(), first.launched)];
        let reused = self.decide_all(&asked).reused.remove(target);
        let mut steps = Outputs {
            by_steps: true,
            ..Outputs::default()
        };
        let same = self.pending.get(target).map(|now| {
            let (first, redactor) = (&first.before, self.redactor());
            first.verify_unchanged(&now.before, Some(&mut steps), redactor, &|_| None)
        });
        if let Some(Err(why)) = same {
            self.pending.remove(target);
            self.refuse(target, why.0);
        }
        reused
    }
}
