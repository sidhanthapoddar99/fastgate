//! The questions that got no answer in time. No process of a run waits for one of them again before a
//! command of the project ran, because each look would wait as long for it. No later run knows of
//! that.

use super::Answers;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::{MutexGuard, PoisonError};
use std::time::Instant;

/// What a run waited for in vain, by the digest of the question. Each process of the run hands it to
/// the next one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Waited(BTreeMap<String, Vain>);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Vain {
    /// How long the run waited in all, in milliseconds, for the questions that failed for the reason
    /// of this one.
    ms: u64,
    /// The first words of what the tool said instead, with every credential masked.
    said: String,
    /// Whether the question is asked again, because it had little time, or a command ran since that
    /// may have made what the tool waited for.
    again: bool,
}

impl Waited {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Opens every question again, once a command of the project ran.
    pub fn reopen(&mut self) {
        self.0.values_mut().for_each(|vain| vain.again = true);
    }

    /// Adds what a later look knows, which went on from this.
    pub fn learn(&mut self, later: &Self) {
        self.0.extend(later.0.clone());
    }
}

/// What this process waited for in vain, and what it was told of the ones before it.
#[derive(Default)]
pub(in crate::verdict_cache) struct Waits {
    all: Waited,
    /// By the reason that stands for the answer, how long the run waited in all, in milliseconds,
    /// and when the last wait ended.
    took: BTreeMap<String, (u64, Instant)>,
}

impl Waits {
    /// Notes that `question` got no answer for the reason `why` from `began` to `ended`, and whether
    /// it is asked `again`. Waits that went on side by side count once.
    pub(in crate::verdict_cache) fn note(
        &mut self,
        (question, why): (String, &str),
        (began, ended): (Instant, Instant),
        (said, again): (String, bool),
    ) {
        let before = self.all.0.get(&question).map_or(0, |vain| vain.ms);
        let (ms, last) = self.took.entry(why.to_owned()).or_insert((0, began));
        let alone = ended.saturating_duration_since(began.max(*last));
        *ms = (*ms).max(before) + alone.as_millis() as u64;
        *last = ended.max(*last);
        let ms = *ms;
        self.all.0.insert(question, Vain { ms, said, again });
    }

    /// What the tool of `question` said, when the run waited for it in vain and does not ask again.
    /// `why` is the reason that stands for the answer.
    pub(in crate::verdict_cache) fn in_vain(
        &mut self,
        question: &str,
        why: &str,
    ) -> Option<String> {
        let vain = self.all.0.get(question).filter(|vain| !vain.again)?;
        let took = self.took.entry(why.to_owned());
        let (ms, _) = took.or_insert((0, Instant::now()));
        *ms = (*ms).max(vain.ms);
        Some(vain.said.clone())
    }

    /// How long the run waited in all, in milliseconds, for the questions that failed for a reason
    /// that `why` names.
    pub(in crate::verdict_cache) fn took(&self, why: &str) -> Option<u64> {
        let named = self.took.iter().find(|(known, _)| why.contains(&known[..]));
        named.map(|(_, (ms, _))| *ms)
    }

    pub(super) fn reopen(&mut self) {
        self.all.reopen();
    }
}

impl Answers {
    /// The questions that the run waited for in vain so far.
    pub(in crate::verdict_cache) fn waited(&self) -> Waited {
        self.waits().all.clone()
    }

    /// Goes on from what an earlier look of this run waited for in vain.
    pub(in crate::verdict_cache) fn waited_before(&mut self, before: &Waited) {
        self.waits().all.learn(before);
    }

    pub(in crate::verdict_cache) fn waits(&self) -> MutexGuard<'_, Waits> {
        self.waits.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests;
