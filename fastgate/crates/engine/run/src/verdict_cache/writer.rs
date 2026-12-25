//! Who wrote the files that changed while a target and its steps ran, so that a message names the
//! config that settles it: the `rewrites` of the target, or the `outputs` of a step.

use super::Run;
use fastgate_base::fs::file::{stamped_now, time_of};
use fastgate_base::fs::inspect::identity;
use std::path::Path;
use std::time::SystemTime;

/// When a target itself started, if it did. The system tells the time of a change by either of two
/// clocks, which lie some milliseconds apart: a change before the start is at most at `last`, and
/// one after it at least at `first`.
#[derive(Clone, Copy)]
pub(super) struct Began {
    first: (i64, i64),
    last: (i64, i64),
}

impl Began {
    pub(super) fn now() -> Self {
        let first = stamped_now();
        let last = time_of(SystemTime::now());
        Self { first, last }
    }

    /// Whether a change came before the start. `None` when its time lies between the clocks.
    fn follows(&self, changed: (i64, i64)) -> Option<bool> {
        if changed < self.first {
            return Some(true);
        }
        (changed > self.last).then_some(false)
    }
}

pub(super) type Started = Option<Began>;

/// Who wrote some files last, as their change times tell.
pub(super) enum Writer {
    /// They were written after the target started, or it needs no step.
    Target,
    /// They were written before it started, when its steps ran. The sentence says what to do.
    Steps(String),
    /// Some were written before and some after, or a time is not known. The sentence is for the
    /// case that a step wrote them.
    Unknown(String),
}

impl Run<'_> {
    /// Who wrote `files`, relative to the checkout's top, last.
    pub(super) fn writer<'f>(
        &self,
        (target, started): (&str, Started),
        files: impl IntoIterator<Item = &'f Path>,
    ) -> Writer {
        let above = self.above.get(target).map_or(&[][..], Vec::as_slice);
        let config = &self.loaded.config;
        let prereqs = config.prerequisites_for(target, above);
        let names: Vec<_> = prereqs
            .iter()
            .map(|(name, _)| format!("`{name}`"))
            .collect();
        let step = match &names[..] {
            [] => return Writer::Target,
            [only] => format!("the recipe {only}"),
            all => format!("one of the recipes {}", all.join(", ")),
        };
        let top = &self.place.repo.top;
        let files: Vec<_> = files.into_iter().collect();
        let (it, its) = match files.len() {
            1 => ("it", "its"),
            _ => ("them", "their"),
        };
        let before = |path: &&Path| {
            let now = identity(top, path).ok().flatten()?;
            started?.follows(now.changed()?)
        };
        let told: Vec<_> = files.iter().map(before).collect();
        if !told.is_empty() && told.iter().all(|before| *before == Some(false)) {
            return Writer::Target;
        }
        if told.is_empty() || told.iter().any(|before| *before != Some(true)) {
            return Writer::Unknown(format!(
                "If {step} writes {it}, name {it} in the `writes` of that recipe instead"
            ));
        }
        let made = fastgate_cache::declared::maker(
            &self.loaded.root,
            &config.made_patterns(target, above),
        );
        if made.is_ok_and(|made| files.iter().all(|path| made(&top.join(path)))) {
            return Writer::Steps(format!(
                "A recipe wrote {it} before `{target}` started, as its `writes` say, so the next \
                 run counts what is there now"
            ));
        }
        Writer::Steps(format!(
            "`{target}` did not write {it}, because {its} last write came before `{target}` \
             started. If {step} writes {it}, name {it} in the `writes` of that recipe"
        ))
    }
}
