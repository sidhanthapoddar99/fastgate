//! Collect advisory evidence only from fresh, verified ladder work.

use super::{Report, Row};
use crate::commands::gate::TARGET;
use crate::runview::rows;
use fastgate_analytics::insights::{self, GateSample, NativeUnit, Observation, UnitKind};
use fastgate_diag::findings::Status as UnitStatus;
use fastgate_run::TargetStatus;
use fastgate_store::{Home, ProjectId};
use fastgate_workspace::config::Loaded;
use serde_json::Value;

impl Report {
    pub(in crate::commands::gate) fn observe_insight_memory(
        &mut self,
        grant: u64,
        finished: &fastgate_queue::Finished,
    ) {
        let measured = self.rungs[..2]
            .iter()
            .any(|row| measured(row, "units", "millis").next().is_some())
            || measured(&self.rungs[2], "targets", "wall_ms")
                .next()
                .is_some();
        if !measured {
            return;
        }
        self.measured_insight_work = true;
        if let Some(sample) =
            crate::commands::insights::memory_sample(TARGET, UnitKind::Gate, grant, finished)
        {
            self.insight_memory.push(sample);
        }
    }

    pub(in crate::commands::gate) fn refresh_insights(
        &mut self,
        home: &Home,
        project: &ProjectId,
        loaded: &Loaded,
    ) {
        if !self.measured_insight_work || self.exit() == 130 {
            return;
        }
        let [lint, types, _, _] = &self.rungs;
        use std::io::IsTerminal;
        self.show_insights = loaded.show_insights() && std::io::stdout().is_terminal();
        self.insights = insights::refresh(
            home,
            project,
            Observation {
                gate: self.measured_gate(),
                native_units: native(lint, UnitKind::Lint)
                    .chain(native(types, UnitKind::Typecheck))
                    .collect(),
                memory: std::mem::take(&mut self.insight_memory),
                ..Observation::default()
            },
        );
    }

    fn measured_gate(&self) -> Option<GateSample> {
        if self.exit() != 0 {
            return None;
        }
        let details = self.rungs[2].details.as_ref()?;
        if !details["stopped"].is_null() {
            return None;
        }
        let targets = measured(&self.rungs[2], "targets", "wall_ms")
            .filter_map(|item| {
                let wall = item["wall_ms"].as_f64()?;
                (wall >= 1.0).then_some((item["name"].as_str()?.to_owned(), wall as u64))
            })
            .collect::<Vec<_>>();
        if targets.len() != details["targets"].as_array()?.len() {
            return None;
        }
        let wall_ms = self.rungs.iter().filter_map(|row| row.elapsed_ms).sum();
        (targets.len() >= 2).then_some(GateSample { wall_ms, targets })
    }
}

fn native(row: &Row, kind: UnitKind) -> impl Iterator<Item = NativeUnit> + '_ {
    measured(row, "units", "millis").filter_map(move |unit| {
        Some(NativeUnit {
            name: unit["name"].as_str()?.to_owned(),
            kind,
            wall_ms: unit["millis"].as_u64()?,
        })
    })
}

fn measured<'a>(row: &'a Row, group: &str, duration: &str) -> impl Iterator<Item = &'a Value> {
    row.details.as_ref().into_iter().flat_map(move |details| {
        rows(details, group).filter(move |item| {
            item[duration].as_f64().is_some_and(|ms| ms > 0.0)
                && item["status"].as_str().is_some_and(finished)
                && item["name"]
                    .as_str()
                    .is_none_or(|name| details["shared_clippy"].get(name).is_none())
        })
    })
}

/// A lint or typecheck unit, or a test target, that passed or failed, so its time measured
/// finished work. Units and targets each spell their status in their own type.
fn finished(word: &str) -> bool {
    [UnitStatus::Passed, UnitStatus::Failed]
        .map(UnitStatus::name)
        .contains(&word)
        || matches!(
            TargetStatus::named(word),
            Some(TargetStatus::Passed | TargetStatus::Failed)
        )
}
