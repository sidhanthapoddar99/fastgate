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
    pub median_bytes: u64,
    pub potential_bytes: u64,
    pub pass_median_bytes: Option<u64>,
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

    fn median(&mut self) -> Option<u64> {
        let n = self.values.len();
        if self.mixed || n < 3 {
            return None;
        }
        self.values.sort_unstable();
        Some(self.values[(n - 1) / 2].midpoint(self.values[n / 2]))
    }

    fn advice(
        &self,
        (project, target, outcome): (&str, &str, &str),
        median: u64,
        green: Option<u64>,
    ) -> Option<WriteAdvice> {
        let written = self
            .values
            .iter()
            .try_fold(0u64, |a, b| a.checked_add(*b))?;
        if written < 1_000_000_000 {
            return None;
        }
        let (baseline, potential) = comparison(&self.values, median, outcome, green)?;
        let next = [
            "fastgate",
            "analyze",
            "time",
            "--by",
            "target",
            "--full",
            "--project",
            project,
            "--target",
            target,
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
            median_bytes: median,
            potential_bytes: potential,
            pass_median_bytes: green,
            message: String::new(),
            next: next.map(str::to_owned).to_vec(),
        };
        advice.message = advice.describe();
        Some(advice)
    }
}

// A failure can end before a fixture is written. Only whole passes can price a comparison.
fn comparison(
    values: &[u64],
    median: u64,
    outcome: &str,
    green: Option<u64>,
) -> Option<(u64, u64)> {
    let lightest = values.iter().copied().find(|v| *v > 0)?;
    let repeated = |base| {
        values
            .iter()
            .filter(|v| v.saturating_sub(base) >= 100_000_000)
            .count()
            >= 2
    };
    let baseline = if outcome == FAILED {
        green
    } else {
        Some(lightest)
    };
    let steady = median >= 250_000_000;
    if !steady && !repeated(lightest) {
        return None;
    }
    if let Some(base) = baseline
        && (outcome == FAILED || repeated(base))
    {
        return Some((base, values.iter().map(|v| v.saturating_sub(base)).sum()));
    }
    Some((values[0], 0))
}

impl WriteAdvice {
    fn describe(&self) -> String {
        let action = match self.outcome.as_str() {
            FAILED => "Check for repeated failure dumps. Keep the first useful report.",
            _ => {
                "Check for repeated fixture copies or traces. Share immutable inputs. Record traces only in a run that looks for a failure."
            }
        };
        let mut message = format!(
            "{} wrote {} over {} measured whole runs that {} ({} unknown). Median per run was {}. {action}",
            self.target,
            bytes(self.written_bytes),
            self.measured,
            self.outcome,
            self.unknown,
            bytes(self.median_bytes),
        );
        if let Some(base) = self.pass_median_bytes {
            message.push_str(&format!(
                " Its green runs wrote {} each (median).",
                bytes(base)
            ));
            if self.potential_bytes > 0 {
                message.push_str(&format!(
                    " Matching that median on heavier failures could avoid at most {}.",
                    bytes(self.potential_bytes)
                ));
            }
        } else if self.potential_bytes > 0 {
            message.push_str(&format!(
                " If larger writes matched the lightest nonzero one ({}), that would save {}.",
                bytes(self.baseline_bytes),
                bytes(self.potential_bytes),
            ));
        }
        message.push_str(" The counter includes builds and cannot identify files.");
        message
    }
}

/// Only Improve asks for this comparison, using runs already read for the time findings.
pub fn recurring_writes(runs: &[&Command]) -> Vec<WriteAdvice> {
    let mut groups = BTreeMap::new();
    for run in runs.iter().filter(|run| run.filter.is_none()) {
        for target in &run.targets {
            let status = target.status.as_str();
            if target.kind != "test" || target.wall.is_zero() || !matches!(status, PASSED | FAILED)
            {
                continue;
            }
            let key = (run.project.as_str(), target.target.as_str());
            let (passed, failed) = groups
                .entry(key)
                .or_insert_with(|| (Samples::default(), Samples::default()));
            let samples = if status == PASSED { passed } else { failed };
            samples.add(target.writes.as_ref().ok());
        }
    }
    let mut rows = Vec::new();
    for ((project, target), (mut passed, mut failed)) in groups {
        let green = passed.median();
        if let Some(median) = green {
            rows.extend(passed.advice((project, target, PASSED), median, None));
        }
        if let Some(median) = failed.median() {
            let matching = green.filter(|_| passed.counter == failed.counter);
            rows.extend(failed.advice((project, target, FAILED), median, matching));
        }
    }
    rows.sort_by_key(|row| Reverse(row.potential_bytes));
    rows
}
