//! Compare whole test executions with the same outcome and write counter.
//! A lighter execution is an observed comparison, not a promise about any one file.

use fastgate_analytics::commands::Command;
use fastgate_analytics::insights::WRITE_CODE;
use fastgate_analytics::outcome::{FAILED, PASSED};
use fastgate_base::format::bytes;
use serde::Serialize;
use std::cmp::Reverse;
use std::collections::BTreeMap;

#[derive(Debug, Serialize)]
pub struct WriteAdvice {
    pub code: &'static str,
    pub project: String,
    pub target: String,
    pub outcome: String,
    pub counter: String,
    pub measured: usize,
    pub unknown: usize,
    pub written_bytes: u64,
    pub baseline_bytes: u64,
    pub potential_bytes: u64,
    pub message: String,
    pub next: Vec<String>,
}

#[derive(Default)]
struct Samples<'a> {
    counter: Option<&'a str>,
    mixed: bool,
    unknown: usize,
    values: Vec<u64>,
}

impl<'a> Samples<'a> {
    fn add(&mut self, reading: Option<&'a (u64, String)>) {
        let Some((value, counter)) = reading else {
            self.unknown += 1;
            return;
        };
        self.mixed |= self.counter.is_some_and(|old| old != counter.as_str());
        self.counter = Some(counter);
        self.values.push(*value);
    }

    fn advice(self, (project, target, outcome): (&str, &str, &str)) -> Option<WriteAdvice> {
        if self.mixed || self.values.len() < 3 {
            return None;
        }
        let written = self.values.iter().try_fold(0u64, |a, b| a.checked_add(*b))?;
        // Ignore a single spike and small differences. A zero cannot price a lighter write.
        let baseline = self.values.iter().copied().filter(|v| *v > 0).min()?;
        let excess = self.values.iter().map(|v| v.saturating_sub(baseline));
        if written < 1_000_000_000 || excess.clone().filter(|v| *v >= 100_000_000).count() < 2 {
            return None;
        }
        let potential = excess.sum();
        let next = [
            "fastgate", "analyze", "time", "--by", "target", "--full", "--project", project,
            "--target", target,
        ];
        let mut advice = WriteAdvice {
            code: WRITE_CODE,
            project: project.into(),
            target: target.into(),
            outcome: outcome.into(),
            counter: self.counter?.into(),
            measured: self.values.len(),
            unknown: self.unknown,
            written_bytes: written,
            baseline_bytes: baseline,
            potential_bytes: potential,
            message: String::new(),
            next: next.map(str::to_owned).to_vec(),
        };
        advice.message = advice.describe();
        Some(advice)
    }
}

impl WriteAdvice {
    fn describe(&self) -> String {
        let action = match self.outcome.as_str() {
            FAILED => "Check for repeated failure dumps. Keep the first useful report.",
            _ => "Check for repeated fixture copies or traces. Share immutable inputs and keep traces on failure.",
        };
        format!(
            "{} wrote {} in {} measured whole tests that {} ({} unknown). {} If larger writes \
             matched the lightest nonzero one ({}), that would save {}. The counter includes \
             builds and cannot identify files.",
            self.target,
            bytes(self.written_bytes),
            self.measured,
            self.outcome,
            self.unknown,
            action,
            bytes(self.baseline_bytes),
            bytes(self.potential_bytes),
        )
    }
}

/// Only Improve asks for this comparison, using runs already read for the time findings.
pub fn recurring_writes(runs: &[&Command]) -> Vec<WriteAdvice> {
    let mut groups = BTreeMap::new();
    for run in runs.iter().filter(|run| run.filter.is_none()) {
        for target in &run.targets {
            let status = target.status.as_str();
            if target.kind != "test" || target.wall.is_zero() || !matches!(status, PASSED | FAILED) {
                continue;
            }
            let key = (run.project.as_str(), target.target.as_str(), status);
            let samples = groups.entry(key).or_insert_with(Samples::default);
            samples.add(target.writes.as_ref().ok());
        }
    }
    let rows = groups.into_iter().filter_map(|(key, group)| group.advice(key));
    let mut rows: Vec<_> = rows.collect();
    rows.sort_by_key(|row| Reverse(row.potential_bytes));
    rows
}
