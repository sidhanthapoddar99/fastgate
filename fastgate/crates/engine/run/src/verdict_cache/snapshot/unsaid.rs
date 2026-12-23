//! What a target counts because a step that runs before it names no `inputs`.
//!
//! Cargo and Go read no ignored file beyond the target's packages, and no other runner is taken to
//! read one outside the target's boundary, but such a step may read any, and no watch sees what a
//! step opens. So the pass rests on every ignored file of the checkout as it is right after the
//! target's steps ran. While nobody touches one, the next run finds them so before its steps, and
//! starts none of them. What the run writes later cannot change what a step did, so it costs the
//! next run its reuse and never this one its pass.
//!
//! Two things are given up for that, because every step that builds an ignored file would else end
//! the reuse. One is a step that does something else when it finds its own output, such as one that
//! passes on a clean checkout alone. The other is an edit to such a file while the steps run.

use crate::verdict_cache::after_steps::IgnoredLook;
use fastgate_cache::declared::{Listing, Request, only_ignored};
use fastgate_cache::files::ignored::Ignored;
use fastgate_workspace::config::Step;
use std::sync::Arc;

#[derive(Clone)]
pub(in crate::verdict_cache) struct Unsaid {
    /// The step, and the line that settles it.
    advice: String,
    pub(in crate::verdict_cache) found: IgnoredLook,
}

fn found(all: Arc<Ignored>, known: &Ignored) -> IgnoredLook {
    IgnoredLook {
        content: Ok(fastgate_base::hex::encode(all.beyond(known))),
        ignored: Some(all),
    }
}

impl Unsaid {
    /// What `request` asks for beyond the ignored files `known`, or `None` when each of `steps` says
    /// what it reads. `after` is what the run found right after them. Without it no step has run,
    /// and the files count as they are now.
    pub(super) fn of(
        steps: &[(&str, &Step)],
        (request, known): (&Request<'_>, &Ignored),
        listing: &Listing<'_>,
        after: Option<&IgnoredLook>,
    ) -> Option<Self> {
        let (step, _) = steps.iter().find(|(_, step)| step.inputs.is_empty())?;
        let look = || only_ignored(request, listing, super::until()).map(|all| found(all, known));
        let found = match after {
            None => look().unwrap_or_else(|why| IgnoredLook::told(Err(why.0))),
            Some(IgnoredLook {
                ignored: Some(all), ..
            }) => found(Arc::clone(all), known),
            Some(told) => {
                // Another target may have written one of them since, so this look only names them.
                let now = look().ok().filter(|now| now.content == told.content);
                now.unwrap_or_else(|| told.clone())
            }
        };
        Some(Self {
            advice: format!(
                "The step `{step}` names no `inputs`, so any ignored file may be one that it \
                 reads. List what it reads in `[step.{step}]`, as in `inputs = [\"path\"]`"
            ),
            found,
        })
    }

    /// Why no pass can rest on these files, when a look could not read them.
    pub(in crate::verdict_cache) fn refusal(&self) -> Option<String> {
        let why = self.found.content.as_ref().err()?;
        Some(format!("{}. {why}", self.advice))
    }

    /// Whether a look that counts `known` anyway already rests on what the run found `after` the
    /// steps.
    pub(in crate::verdict_cache) fn rests_on(&self, after: &IgnoredLook, known: &Ignored) -> bool {
        self.found.content
            == match &after.ignored {
                Some(all) => found(Arc::clone(all), known).content,
                None => after.content.clone(),
            }
    }
}
