//! What a gate says when passes of targets that always run answered for them.

use super::Row;
use crate::commands::status::age;
use crate::runview::{rows, verdict};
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

/// The targets that ran although a pass no older than a day would answer for them, because others
/// beside them had to run.
pub(in crate::commands::gate) struct Again {
    targets: Vec<String>,
    because: Vec<String>,
}

impl Again {
    /// The targets among the passes of `looks` that always run, when `left` has to run. `None`
    /// when there are none.
    pub(in crate::commands::gate) fn of(
        loaded: &Loaded,
        looks: [&Answered; 2],
        left: Vec<String>,
    ) -> Option<Self> {
        let passes = looks.into_iter().flat_map(|answered| &answered.passes);
        let always = passes.map(|(name, _)| name);
        let always = always.filter(|name| always_runs(loaded, name));
        let targets: Vec<_> = always.cloned().collect();
        (!targets.is_empty()).then_some(Self {
            targets,
            because: left,
        })
    }

    /// What of this the rungs of the gate bear out. The look finds it before anything runs, and
    /// then a gate may be refused or stopped, or a rung may fail before the targets' turn.
    pub(super) fn borne_out<'r>(&self, rungs: impl Iterator<Item = &'r Row>) -> Option<Self> {
        let targets = rungs.filter_map(|rung| rung.details.as_ref());
        let targets =
            targets.flat_map(|own| rows(own, "targets").chain(rows(&own["commands"], "targets")));
        let ran = targets.filter(|row| {
            row["reused"].is_null() && !matches!(row["status"].as_str(), None | Some("not_run"))
        });
        let ran: Vec<_> = ran.filter_map(|row| row["name"].as_str()).collect();
        let of = |names: &[String]| {
            let names = names.iter().filter(|name| ran.contains(&name.as_str()));
            names.cloned().collect::<Vec<_>>()
        };
        let (targets, because) = (of(&self.targets), of(&self.because));
        (!targets.is_empty() && !because.is_empty()).then_some(Self { targets, because })
    }

    pub(super) fn text(&self) -> String {
        let verb = if self.targets.len() == 1 {
            "has"
        } else {
            "have"
        };
        let line = format!(
            "{} {verb} a green result of the last 24 hours, but a gate uses it only when nothing \
             else has to run. Here {} had to: see its `cache.why` in --json, or `fastgate why`.",
            self.targets.join(", "),
            self.because.join(", ")
        );
        verdict::single_line(&line)
    }

    pub(super) fn document(&self) -> Value {
        json!({"targets": self.targets, "because": self.because, "line": self.text()})
    }
}

/// When the run with this ID began: the ID opens with that time in hex.
fn began(id: &str) -> Option<i64> {
    i64::from_str_radix(id.split('-').next()?, 16).ok()
}
