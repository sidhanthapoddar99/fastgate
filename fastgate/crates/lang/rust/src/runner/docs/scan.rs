//! Validate the stable rustdoc transcript before publishing its case results.

use super::stand_in::{OPENS, SKIPS, UNKNOWN};
use crate::runner::pretty::{self, Summary};
use fastgate_run::case::{CaseId, CaseResult, Reported};
use fastgate_workspace::config::project::RunIgnored;
use std::collections::BTreeSet;

const MAX_CASES: usize = 100_000;
/// The most bytes kept of what one failed doctest printed.
const MAX_DETAIL: usize = 8 * 1024;
const MAX_NAME_BYTES: usize = 4 * 1024 * 1024;

pub(super) struct Scan<'a> {
    /// The group that holds each package's cases.
    groups: &'a [String],
    /// The suites the stand-in may omit. None for a single call without the stand-in.
    skipped: Option<&'a BTreeSet<usize>>,
    unknown: bool,
    /// The packages it opened so far.
    places: BTreeSet<usize>,
    /// The package whose output is read, and how many suites of it have closed.
    package: Option<(usize, usize)>,
    /// The texts of which a selected case's name holds one; none selects every case.
    selection: &'a [String],
    policy: RunIgnored,
    build: Option<bool>,
    current: Option<Suite>,
    names: BTreeSet<String>,
    name_bytes: usize,
    rows: Vec<CaseResult>,
    fault: Option<&'static str>,
}

struct Suite {
    expected: usize,
    rows: Vec<CaseResult>,
    details: bool,
    /// The failed case whose output is being read.
    told: Option<usize>,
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

/// `line` with the example's own place where a panic names the file that rustdoc wrote for it,
/// which is gone by now. `name` is such as `src/lib.rs - show (line 6)`.
fn in_source(line: &str, name: &str) -> String {
    let placed = || {
        let (before, place) = line.split_once("panicked at ")?;
        let (file, example) = name.split_once(" - ")?;
        let (number, _) = example.rsplit_once("(line ")?.1.split_once(')')?;
        let written = place.contains("rustdoctest");
        written.then(|| format!("{before}panicked at {file}:{number}:"))
    };
    placed().unwrap_or_else(|| line.to_owned())
}

pub(super) enum Evidence {
    Cases(Vec<CaseResult>),
    BuildFailed,
    /// The stand-in for rustdoc never started, so no suite can be placed.
    Unplaced,
    Incomplete(Vec<CaseResult>, &'static str),
}

impl<'a> Scan<'a> {
    pub(super) fn new(
        groups: &'a [String],
        skipped: Option<&'a BTreeSet<usize>>,
        selection: &'a [String],
        policy: RunIgnored,
    ) -> Self {
        Self {
            groups,
            skipped,
            unknown: false,
            places: BTreeSet::new(),
            package: skipped.is_none().then_some((0, 0)),
            selection,
            policy,
            build: None,
            current: None,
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
                _ => {
                    self.detail(line);
                    Ok(())
                }
            };
        }
        if let Some(summary) = summary? {
            return self.close(summary);
        }
        if let Some(skipped) = self.skipped {
            if line == UNKNOWN {
                self.unknown = true;
                return Ok(());
            }
            if let Some(place) = line
                .strip_prefix(OPENS)
                .or_else(|| line.strip_prefix(SKIPS))
            {
                return self.open(place, line.starts_with(SKIPS), skipped);
            }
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
                told: None,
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

    /// Gives a line between the rows and the closing counts to the failed case it is about.
    fn detail(&mut self, line: &str) {
        let Some(suite) = &mut self.current else {
            return;
        };
        if let Some(name) = line
            .strip_prefix("---- ")
            .and_then(|name| name.strip_suffix(" stdout ----"))
        {
            let named = |row: &CaseResult| row.id.name() == name;
            suite.told = suite.rows.iter().position(named);
        } else if line == "failures:" {
            suite.told = None;
        } else if let Some(at) = suite.told {
            let row = &mut suite.rows[at];
            if row.output.len() + line.len() < MAX_DETAIL {
                let line = in_source(line, row.id.name());
                row.output.push_str(&line);
                row.output.push('\n');
            }
        }
    }

    /// Takes the next package from the stand-in. Cargo runs each package once, and the package
    /// before it must have reported.
    fn open(
        &mut self,
        place: &str,
        omitted: bool,
        skipped: &BTreeSet<usize>,
    ) -> Result<(), &'static str> {
        let place = place.parse().ok().filter(|at| *at < self.groups.len());
        let place: usize = place.ok_or("an unknown package reported doctests")?;
        if self.current.is_some() || self.silent() {
            return Err("rustdoc did not finish reporting the doctests of one package");
        }
        if !self.places.insert(place) {
            return Err("rustdoc reported the doctests of one package twice");
        }
        if skipped.contains(&place) != omitted {
            return Err("the doctest selection disagrees with the packages requested");
        }
        self.package = (!omitted).then_some((place, 0));
        Ok(())
    }

    /// Whether the open package has closed no suite yet.
    fn silent(&self) -> bool {
        self.package.is_some_and(|(_, closed)| closed == 0)
    }

    fn case(&mut self, row: &str) -> Result<(), &'static str> {
        let group = self
            .package
            .map(|(place, _)| &self.groups[place])
            .ok_or("rustdoc reported a case of no package")?;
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
            || !(self.selection.is_empty()
                || self.selection.iter().any(|s| name.contains(s.as_str())))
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
        let id = format!("{group} {name}");
        if !self.names.insert(id.clone()) {
            return Err("rustdoc reported a case twice");
        }
        let mut case = CaseResult::new(CaseId(id), outcome, None);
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
        // Each case of the suite took no longer than the whole suite.
        for row in &mut suite.rows {
            row.at_most = (row.reported == Reported::Passed).then_some(summary.elapsed_upper);
        }
        self.rows.append(&mut suite.rows);
        if let Some((_, closed)) = &mut self.package {
            *closed += 1;
        }
        Ok(())
    }

    /// The package that the output was about when it stopped, for a message about what is missing.
    pub(super) fn subject(&self) -> Option<usize> {
        let missing = || (0..self.groups.len()).find(|place| !self.places.contains(place));
        let open = self
            .package
            .filter(|_| self.current.is_some() || self.silent());
        open.map(|(place, _)| place).or_else(missing)
    }

    pub(super) fn finish(self, exit: Option<i32>, killed: bool) -> Evidence {
        if killed {
            return Evidence::Incomplete(
                self.rows,
                "the doctest package exceeded its target deadline",
            );
        }
        if self.skipped.is_some()
            && (self.unknown || self.places.is_empty())
            && self.build == Some(true)
        {
            return Evidence::Unplaced;
        }
        if let Some(fault) = self.fault {
            return Evidence::Incomplete(self.rows, fault);
        }
        if exit == Some(101)
            && self.build == Some(false)
            && self.current.is_none()
            && self.package.is_none_or(|(_, closed)| closed == 0)
        {
            return Evidence::BuildFailed;
        }
        let unopened = self.skipped.is_some() && self.places.len() < self.groups.len();
        if self.build != Some(true) || self.current.is_some() || self.silent() || unopened {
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
