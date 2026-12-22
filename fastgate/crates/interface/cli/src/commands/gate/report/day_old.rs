//! What a gate says when passes of targets that always run answered for them.

use crate::commands::status::age;
use crate::runview::verdict;
use fastgate_run::verdict_cache::{Answered, always_runs};
use fastgate_workspace::config::Loaded;
use serde_json::{Value, json};

/// The targets that always run and that a pass answered, each with the time its run began, in
/// milliseconds since 1970.
pub(in crate::commands::gate) struct DayOld(Vec<(String, i64)>);

impl DayOld {
    /// The targets among the passes of `looks` that always run. `None` when there are none.
    pub(in crate::commands::gate) fn of<'a>(
        loaded: &Loaded,
        looks: impl Iterator<Item = &'a Answered>,
    ) -> Option<Self> {
        let passes = looks.flat_map(|answered| &answered.passes);
        let always = passes.filter(|(name, _)| always_runs(loaded, name));
        // An origin that does not say when it began reads as the oldest there could be.
        let targets = always.map(|(name, answer)| {
            let began = began(&answer.pass.origin).unwrap_or_default();
            (name.clone(), began)
        });
        let targets: Vec<_> = targets.collect();
        (!targets.is_empty()).then_some(Self(targets))
    }

    pub(super) fn text(&self) -> String {
        let named = |(name, began): &(String, i64)| format!("{name} ({})", age(*began));
        let named: Vec<_> = self.0.iter().map(named).collect();
        format!(
            "reused though they always run: {}. Nothing outside the checkout, such as a service or \
             a list on the network, was checked again. Such a pass holds for 24 hours; --no-cache \
             runs everything.",
            verdict::single_line(&named.join(", "))
        )
    }

    pub(super) fn document(&self) -> Value {
        let targets = self.0.iter();
        let targets = targets.map(|(name, began)| json!({"name": name, "started_ms": began}));
        json!({"targets": targets.collect::<Vec<_>>(), "line": self.text()})
    }
}

/// When the run with this ID began: the ID opens with that time in hex.
fn began(id: &str) -> Option<i64> {
    i64::from_str_radix(id.split('-').next()?, 16).ok()
}
