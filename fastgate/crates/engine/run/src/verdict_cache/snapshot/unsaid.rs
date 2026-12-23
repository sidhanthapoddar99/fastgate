//! What a Rust or a Go target counts because a step that runs before it names no `inputs`.
//!
//! Cargo and Go read no ignored file beyond the target's packages, but such a step may read any,
//! and no watch sees what a step opens. So the pass rests on the content of every ignored file
//! from before the first step on, and only a run that ends with the same content stores one. The
//! proof that shared steps left the inputs alone asks nothing of these files, because a change to
//! one costs the pass and never the run.

use crate::process::redact::Redactor;
use fastgate_cache::Unkeyable;
use fastgate_cache::declared::{Listing, Request, only_ignored};
use fastgate_cache::files::ignored::Ignored;
use fastgate_workspace::config::{FastIgnore, Step};
use std::sync::Arc;

pub(in crate::verdict_cache) struct Unsaid {
    /// The step, and the line that settles it.
    advice: String,
    pub(super) ignored: Arc<Ignored>,
    /// The content of the ignored files from before the first step. A look gives its own, until
    /// the run says what its first look found.
    pub(in crate::verdict_cache) begun: String,
}

impl Unsaid {
    /// What `request` asks for, or `None` when each of `steps` says what it reads.
    pub(super) fn of(
        steps: &[(&str, &Step)],
        request: &Request<'_>,
        listing: &Listing<'_>,
    ) -> Result<Option<Self>, Unkeyable> {
        let Some((step, _)) = steps.iter().find(|(_, step)| step.inputs.is_empty()) else {
            return Ok(None);
        };
        let advice = format!(
            "The step `{step}` names no `inputs`, so any ignored file may be one that it reads. \
             List what it reads in `[step.{step}]`, as in `inputs = [\"path\"]`"
        );
        // No key by nature, because files that cannot be read must not stop the run.
        let ignored = only_ignored(request, listing, super::until())
            .map_err(|why| Unkeyable::keyless(format!("{advice}. {}", why.0)))?;
        let content = [ignored.installed(), ignored.files()];
        Ok(Some(Self {
            begun: content.map(fastgate_base::hex::encode).concat(),
            advice,
            ignored,
        }))
    }

    /// Whether the later look `now` found the content from before the first step.
    pub(super) fn verify(
        &self,
        now: Option<&Self>,
        redactor: &Redactor,
        rules: &FastIgnore,
    ) -> Result<(), Unkeyable> {
        if now.is_some_and(|now| now.begun == self.begun) {
            return Ok(());
        }
        let file = now.and_then(|now| self.ignored.changed(&now.ignored).pop_first());
        let what = file.map(|file| redactor.ignored_description(file.as_ref()));
        let shown = file.filter(|file| redactor.visible_ignored(file.as_ref()).is_some());
        let hint = shown.and_then(|file| rules.hint(file.as_ref()));
        Err(Unkeyable::new(format!(
            "{} changed after the run began, so no pass is stored. {}{}",
            what.unwrap_or_else(|| "an ignored file".into()),
            self.advice,
            hint.map_or_else(String::new, |hint| format!(". {hint}"))
        )))
    }
}
