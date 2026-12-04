//! Collect advisory evidence only from fresh, verified ladder work.

use super::{Lane, Report, Row};
use fastgate_config::Loaded;
use fastgate_home::{Home, ProjectId};
use fastgate_status::insights::{self, GateSample, NativeUnit, Observation, UnitKind};
use serde_json::Value;

impl Report {
    /// Whether any verified worker result describes work beyond cached credit and config checks.
    pub(in crate::commands::gate) fn ran_work(&self) -> bool {
        let [lint, typecheck, test, check] = &self.rungs;
        [lint, typecheck].iter().any(|row| row.ran_fresh("units"))
            || test.ran_fresh("targets")
            || test.details.as_ref().is_some_and(|details| {
                details["steps"].as_array().is_some_and(|steps| {
                    steps.iter().any(|step| {
                        step["passed"] == true
                            || step["wall_ms"].as_f64().is_some_and(|ms| ms > 0.0)
                    })
                })
            })
            || check
                .details
                .as_ref()
                .is_some_and(|details| details["hook_body_ms"].is_u64())
    }

    pub(in crate::commands::gate) fn observe_insight_memory(
        &mut self,
        lane: Lane,
        grant: u64,
        finished: &fastgate_queue::Finished,
    ) {
        let measured = match lane {
            Lane::Edit => self.rungs[..2]
                .iter()
                .any(|row| measured(row, "units", "millis").next().is_some()),
            Lane::Suite | Lane::Test => measured(&self.rungs[2], "targets", "wall_ms")
                .next()
                .is_some(),
        };
        if !measured {
            return;
        }
        self.measured_insight_work = true;
        if let Some(sample) = fastgate_status::insights::MemorySample::from_finished(
            lane.target(),
            UnitKind::Gate,
            grant,
            finished,
        ) {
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

impl Row {
    fn ran_fresh(&self, group: &str) -> bool {
        fresh(self, group).next().is_some()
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

fn fresh<'a>(row: &'a Row, group: &str) -> impl Iterator<Item = &'a Value> {
    rows(row, group, None)
}

fn measured<'a>(row: &'a Row, group: &str, duration: &str) -> impl Iterator<Item = &'a Value> {
    rows(row, group, Some(duration))
}

fn rows<'a>(row: &'a Row, group: &str, duration: Option<&str>) -> impl Iterator<Item = &'a Value> {
    row.details.as_ref().into_iter().flat_map(move |details| {
        details[group]
            .as_array()
            .into_iter()
            .flatten()
            .filter(move |item| {
                duration.is_none_or(|key| item[key].as_f64().is_some_and(|ms| ms > 0.0))
                    && matches!(item["status"].as_str(), Some("passed" | "failed"))
                    && !details["cache"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .any(|note| {
                            note["target"] == item["name"]
                                && (note["decision"] == "hit"
                                    || note["lane"] == "same gate invocation")
                        })
            })
    })
}
