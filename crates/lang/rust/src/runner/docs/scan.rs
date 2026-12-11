//! Validate the stable rustdoc transcript before publishing its case results.

use crate::runner::pretty::{self, Summary};
use fastgate_run::case::{CaseId, CaseResult, Reported};
use fastgate_workspace::config::project::RunIgnored;
use std::collections::BTreeSet;
use std::time::Duration;

const MAX_CASES: usize = 100_000;
const MAX_NAME_BYTES: usize = 4 * 1024 * 1024;

pub(super) struct Scan<'a> {
    group: &'a str,
    selection: Option<&'a str>,
    policy: RunIgnored,
    budget: Option<Duration>,
    build: Option<bool>,
    current: Option<Suite>,
    closed: usize,
    names: BTreeSet<String>,
    name_bytes: usize,
    rows: Vec<CaseResult>,
    fault: Option<&'static str>,
}

struct Suite {
    expected: usize,
    rows: Vec<CaseResult>,
    details: bool,
}

impl Suite {
    fn agrees(&self, summary: &Summary) -> bool {
        let count = |outcome| {
            self.rows
                .iter()
                .filter(|row| row.reported == outcome)
                .count()
        };
        self.expected == self.rows.len()
            && summary.measured == 0
            && summary.passed == count(Reported::Passed)
            && summary.failed == count(Reported::Failed)
            && summary.ignored == count(Reported::Skipped)
    }
}

pub(super) enum Evidence {
    Cases(Vec<CaseResult>),
    BuildFailed,
    Incomplete(Vec<CaseResult>, &'static str),
}

impl<'a> Scan<'a> {
    pub(super) fn new(
        group: &'a str,
        selection: Option<&'a str>,
        policy: RunIgnored,
        budget: Option<Duration>,
    ) -> Self {
        Self {
            group,
            selection,
            policy,
            budget,
            build: None,
            current: None,
            closed: 0,
            names: BTreeSet::new(),
            name_bytes: 0,
            rows: Vec::new(),
            fault: None,
        }
    }

    pub(super) fn line(&mut self, line: &str) {
        if self.fault.is_none() {
            self.fault = self.read(line).err();
        }
    }

    fn read(&mut self, line: &str) -> Result<(), &'static str> {
        let summary = pretty::summary(line);
        if let Some(suite) = self.current.as_ref().filter(|suite| suite.details) {
            // Captured failure output can contain lines that look like harness output.
            return match summary {
                Ok(Some(summary)) if suite.agrees(&summary) => self.close(summary),
                _ => Ok(()),
            };
        }
        if let Some(summary) = summary? {
            return self.close(summary);
        }
        if let Some(expected) = pretty::suite_size(line)? {
            if self.build != Some(true) || self.current.is_some() {
                return Err(
                    "rustdoc opened a suite without a completed build or before closing its previous suite",
                );
            }
            if self.rows.len().saturating_add(expected) > MAX_CASES {
                return Err("rustdoc exceeded the case count limit");
            }
            self.current = Some(Suite {
                expected,
                rows: Vec::new(),
                details: false,
            });
        } else if line == "failures:" {
            let suite = self
                .current
                .as_mut()
                .ok_or("rustdoc printed failures outside a suite")?;
            suite.details = true;
        } else if let Some(row) = line.strip_prefix("test ") {
            self.case(row)?;
        } else if self.current.is_none()
            && line.starts_with('{')
            && let Ok(event) = serde_json::from_str::<serde_json::Value>(line)
            && event["reason"] == "build-finished"
        {
            let success = event["success"]
                .as_bool()
                .ok_or("Cargo omitted the build verdict")?;
            if self.build.replace(success).is_some() {
                return Err("Cargo reported its build verdict twice");
            }
        }
        Ok(())
    }

    fn case(&mut self, row: &str) -> Result<(), &'static str> {
        let suite = self
            .current
            .as_mut()
            .ok_or("rustdoc reported a case outside a suite")?;
        let (name, status) = row
            .rsplit_once(" ... ")
            .ok_or("rustdoc reported an unreadable case")?;
        let outcome = match status {
            "ok" => Reported::Passed,
            "FAILED" => Reported::Failed,
            status if status == "ignored" || status.starts_with("ignored, ") => Reported::Skipped,
            _ => return Err("rustdoc reported an unknown case outcome"),
        };
        if name.is_empty()
            || self
                .selection
                .is_some_and(|selection| !name.contains(selection))
        {
            return Err("rustdoc reported an unselected case");
        }
        if outcome == Reported::Skipped && self.policy != RunIgnored::Default {
            return Err("rustdoc did not run an ignored case selected by policy");
        }
        self.name_bytes = self.name_bytes.saturating_add(name.len());
        if self.name_bytes > MAX_NAME_BYTES || suite.rows.len() >= suite.expected {
            return Err("rustdoc exceeded the declared case or name limit");
        }
        if !self.names.insert(name.to_owned()) {
            return Err("rustdoc reported a case twice");
        }
        let mut case = CaseResult::new(CaseId(format!("{} {name}", self.group)), outcome, None);
        case.retries = Some(0);
        suite.rows.push(case);
        Ok(())
    }

    fn close(&mut self, summary: Summary) -> Result<(), &'static str> {
        let mut suite = self
            .current
            .take()
            .ok_or("rustdoc closed a suite it had not opened")?;
        if !suite.agrees(&summary) {
            return Err("rustdoc's closing counts disagree with its case results");
        }
        if self
            .budget
            .is_some_and(|budget| summary.elapsed_upper <= budget)
        {
            for row in &mut suite.rows {
                row.within_budget = row.reported == Reported::Passed;
            }
        }
        self.rows.append(&mut suite.rows);
        self.closed += 1;
        Ok(())
    }

    pub(super) fn finish(self, exit: Option<i32>, killed: bool) -> Evidence {
        if killed {
            return Evidence::Incomplete(
                self.rows,
                "the doctest package exceeded its target deadline",
            );
        }
        if let Some(fault) = self.fault {
            return Evidence::Incomplete(self.rows, fault);
        }
        if exit == Some(101)
            && self.build == Some(false)
            && self.current.is_none()
            && self.closed == 0
        {
            return Evidence::BuildFailed;
        }
        if self.build != Some(true) || self.current.is_some() || self.closed == 0 {
            return Evidence::Incomplete(self.rows, "Cargo did not finish reporting doctests");
        }
        let failed = self.rows.iter().any(|row| row.reported == Reported::Failed);
        if exit != Some(if failed { 101 } else { 0 }) {
            return Evidence::Incomplete(
                self.rows,
                "Cargo's exit disagrees with the doctest cases",
            );
        }
        Evidence::Cases(self.rows)
    }
}
