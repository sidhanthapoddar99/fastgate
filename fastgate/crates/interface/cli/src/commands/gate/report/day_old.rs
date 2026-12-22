//! What a gate says when passes of targets that always run answered for them.

use crate::commands::status::age;
use crate::runview::verdict;
use fastgate_run::verdict_cache::{Answered, always_runs};
use fastgate_workspace::config::Loaded;
use serde::Serialize;

#[derive(Serialize)]
pub(in crate::commands::gate) struct DayOld {
    targets: Vec<String>,
    /// When the oldest of the runs that made the passes began, in milliseconds since 1970.
    oldest_ms: i64,
}

impl DayOld {
    /// The targets among the passes of `looks` that always run. `None` when there are none.
    pub(in crate::commands::gate) fn of<'a>(
        loaded: &Loaded,
        looks: impl Iterator<Item = &'a Answered>,
    ) -> Option<Self> {
        let passes = looks.flat_map(|answered| &answered.passes);
        let always = passes.filter(|(name, _)| always_runs(loaded, name));
        let (targets, began): (Vec<_>, Vec<_>) = always
            .map(|(name, answer)| (name.clone(), began(&answer.pass.origin)))
            .unzip();
        // An origin that does not say when it began reads as the oldest there could be.
        let oldest_ms = began.into_iter().map(Option::unwrap_or_default).min()?;
        Some(Self { targets, oldest_ms })
    }

    pub(super) fn text(&self) -> String {
        format!(
            "reused though they always run, from a run {}: {}. Nothing outside the checkout, \
             such as a service or a list on the network, was checked again. Such a pass holds for \
             24 hours; --no-cache runs everything.",
            age(self.oldest_ms),
            verdict::single_line(&self.targets.join(", "))
        )
    }
}

/// When the run with this ID began: the ID opens with that time in hex.
fn began(id: &str) -> Option<i64> {
    i64::from_str_radix(id.split('-').next()?, 16).ok()
}
