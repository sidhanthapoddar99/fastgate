//! nextest's streamed libtest JSON, `libtest-json-plus`: one line per event. A test's end becomes a
//! case result as it happens, for live progress and for a run that is killed before its report is
//! written. The stream also gives the inventory, with no separate list step: a suite's events name
//! its test program, and every case that ended, apart from ignored ones, was selected.
//!
//! Suite segments can interleave or share the same event prefix. Closing counts are
//! kept by private binary ID and reconciled with final report rows and observed test ends.

mod counts;

use super::list::Unique;
use crate::case::{CaseId, CaseResult, Reported, budget_conflict, rust_binary_id as binary_id};
use counts::{Binary, Counts};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

/// What one stdout line of a run is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    /// A case ended.
    Case(CaseResult),
    /// Another libtest event, such as a test or suite starting.
    Event,
    /// Not a libtest event: ordinary output, which belongs in the log.
    Other,
}

/// The test programs whose events share one name prefix, `<crate>::<binary name>`. A library, a
/// binary and an integration test of one package can share it, and a test event carries only the
/// prefix, so a prefix with more than one program cannot say which program a case belongs to.
#[derive(Debug, Default)]
struct Suite {
    binaries: BTreeMap<String, Binary>,
    /// Case ends as they appeared, before any private binary is assigned.
    ends: Vec<End>,
}

#[derive(Debug)]
struct End {
    test: String,
    reported: Reported,
    candidates: Vec<String>,
    duration: Option<Duration>,
}

impl Suite {
    /// The one program under this prefix, if there is exactly one with a known kind.
    fn id(&self) -> Option<&str> {
        if self.binaries.len() == 1 {
            self.binaries.first_key_value().map(|(id, _)| id.as_str())
        } else {
            None
        }
    }
}

/// The stream so far.
#[derive(Debug, Default)]
pub struct Stream {
    /// Keyed by the event name's prefix.
    suites: BTreeMap<String, Suite>,
    /// The cases that ended, apart from ignored ones, in order, each once.
    cases: Vec<CaseId>,
    seen: BTreeSet<CaseId>,
    /// A case ended under a prefix that did not name one program.
    unresolved: bool,
    /// Cases that started and have not ended, by event name, each with how many starts are
    /// open: two programs that share a prefix start cases of one event name. nextest does not
    /// announce every case's start, but one it announced and never ended leaves the stream in
    /// doubt.
    running: BTreeMap<String, usize>,
    /// Test events that could not be read: no name, or a name with no test program.
    malformed: Vec<String>,
    /// What the log holds for each case that did not pass, from the stream.
    logged: BTreeMap<CaseId, CaseResult>,
    first_failure: Option<(String, usize)>,
}

impl Stream {
    /// Reads one line.
    pub fn read(&mut self, line: &str) -> Line {
        let Ok(Unique(v)) = serde_json::from_str::<Unique<Value>>(line) else {
            if line.contains("\"type\"") {
                self.malformed.push("malformed JSON event".to_owned());
            }
            return Line::Other;
        };
        let value = Value::Object(v.into_iter().collect());
        match value.get("type").and_then(Value::as_str) {
            Some("suite") => {
                #[derive(serde::Deserialize)]
                struct Fields {
                    nextest: Unique<Value>,
                }
                match serde_json::from_str::<Fields>(line) {
                    Ok(fields) => {
                        let _ = fields.nextest;
                        self.suite(&value);
                    }
                    Err(e) => self
                        .malformed
                        .push(format!("a suite event is malformed: {e}")),
                }
                Line::Event
            }
            Some("test") => self.test(&value),
            Some(_) => Line::Event,
            None => Line::Other,
        }
    }

    /// The stream inventory is available only when every case has an unambiguous ID.
    pub fn inventory(&self, rows: &[CaseResult]) -> Option<Vec<CaseId>> {
        let whole = !self.suites.is_empty()
            && !self.unresolved
            && self.unproved_starts(rows).next().is_none()
            && self.malformed.is_empty()
            && self.suites.values().all(|s| {
                s.id().is_some()
                    && s.binaries
                        .values()
                        .all(|b| b.consistent(false, true).is_ok())
            });
        whole.then(|| self.cases.clone())
    }

    /// A completed stream's declared and observed ends must agree with the private report.
    pub fn reconcile(
        &self,
        rows: &[CaseResult],
        budget: Option<Duration>,
        stopped: bool,
        check_totals: bool,
    ) -> Result<(), String> {
        let announced: BTreeSet<&str> = self
            .suites
            .values()
            .flat_map(|suite| suite.binaries.keys().map(String::as_str))
            .collect();
        for row in rows.iter().filter(|row| row.reported != Reported::Skipped) {
            if !row
                .id
                .group()
                .is_some_and(|group| announced.contains(group))
            {
                return Err(format!("report case `{}` has no announced binary", row.id));
            }
        }
        for (prefix, suite) in &self.suites {
            suite
                .reconcile(rows, budget, stopped, check_totals)
                .map_err(|why| format!("suite `{prefix}`: {why}"))?;
        }
        Ok(())
    }

    pub fn saw_case_results(&self) -> bool {
        !self.cases.is_empty()
    }

    pub fn saw_failure(&self) -> bool {
        self.first_failure.is_some()
    }

    /// Resolve the first end through the report when two binaries share a stream prefix.
    pub fn first_failed_case(&self, rows: &[CaseResult]) -> Option<CaseId> {
        let (prefix, index) = self.first_failure.as_ref()?;
        let end = self.suites.get(prefix)?.ends.get(*index)?;
        let mut possible = rows.iter().filter(|row| {
            outcome(row.reported) == outcome(end.reported)
                && row.id.name() == end.test
                && row
                    .id
                    .group()
                    .is_some_and(|group| end.candidates.iter().any(|id| id == group))
        });
        let first = possible.next()?;
        possible.next().is_none().then(|| first.id.clone())
    }

    /// What leaves the stream in doubt whatever nextest's exit says: a case that started and
    /// never ended, and a test event that could not be read. Each is a fault, exit 3, because a
    /// case nobody saw end may be missing from the list and the report alike.
    pub fn doubts(&self, target: &str, rows: &[CaseResult]) -> Vec<fast_gate_diag::Diagnostic> {
        use fast_gate_diag::{Diagnostic, codes::run as code};
        let mut out = Vec::new();
        let pending: Vec<_> = self.unproved_starts(rows).collect();
        if !pending.is_empty() {
            let names: Vec<_> = pending
                .iter()
                .take(5)
                .map(|(name, _)| format!("`{name}`"))
                .collect();
            out.push(Diagnostic::error(
                &code::REPORT_DISAGREES,
                format!(
                    "target `{target}`: {} case(s) started and never ended: {}",
                    pending.iter().map(|(_, count)| count).sum::<usize>(),
                    names.join(", ")
                ),
            ));
        }
        if !self.malformed.is_empty() {
            out.push(Diagnostic::error(
                &code::REPORT_DISAGREES,
                format!(
                    "target `{target}`: {} test event(s) could not be read, the first: {}",
                    self.malformed.len(),
                    self.malformed[0]
                ),
            ));
        }
        out
    }

    // nextest can emit a start for a skipped case, then close the suite without its ignored
    // event. Only an independently reported skip of the same case can account for that start.
    fn unproved_starts<'a>(
        &'a self,
        rows: &'a [CaseResult],
    ) -> impl Iterator<Item = (&'a str, usize)> {
        self.running.iter().filter_map(move |(name, &count)| {
            let proved = name
                .split_once('$')
                .and_then(|(prefix, test)| {
                    self.suites
                        .get(prefix)
                        .map(|suite| suite.unstreamed_skips(test, rows))
                })
                .unwrap_or_default();
            let pending = count.saturating_sub(proved);
            (pending != 0).then_some((name.as_str(), pending))
        })
    }

    /// Records the original fields written to the log for a streamed failure.
    pub fn log(&mut self, result: &CaseResult) {
        self.logged.insert(result.id.clone(), result.clone());
    }

    pub fn logged(&self, id: &CaseId) -> Option<&CaseResult> {
        self.logged.get(id)
    }

    /// A setup exit may be retried only when nothing ran or even tried to start.
    pub fn pristine(&self) -> bool {
        !self.started()
            && self.running.is_empty()
            && self.malformed.is_empty()
            && self.cases.is_empty()
            && !self.unresolved
    }

    /// Whether any suite started: nextest built the test programs and began the run.
    pub fn started(&self) -> bool {
        !self.suites.is_empty()
    }

    fn suite(&mut self, v: &Value) {
        if let Err(why) = self.suite_event(v) {
            self.malformed.push(why);
        }
    }

    fn suite_event(&mut self, v: &Value) -> Result<(), String> {
        let field = |k: &str| {
            v.pointer(&format!("/nextest/{k}"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| format!("a suite has no `{k}`"))
        };
        let (krate, name, kind) = (field("crate")?, field("test_binary")?, field("kind")?);
        let binary = binary_id(krate, name, kind);
        if binary.is_empty() {
            return Err(format!("a suite reported unknown kind `{kind}`"));
        }
        let suite = self.suites.entry(format!("{krate}::{name}")).or_default();
        let state = suite.binaries.entry(binary).or_default();
        match v.get("event").and_then(Value::as_str) {
            Some("started") => state.start(v),
            Some("ok") => state.end(v, false),
            Some("failed") => state.end(v, true),
            other => Err(format!("a suite reported unknown event {other:?}")),
        }
    }

    fn test(&mut self, v: &Value) -> Line {
        let event = v.get("event").and_then(Value::as_str);
        let reason = v.get("reason").and_then(Value::as_str);
        let Some(name) = v.get("name").and_then(Value::as_str) else {
            self.malformed
                .push(format!("a test event with no name: {}", short(v)));
            return Line::Event;
        };
        let flaky_failure = reason == Some("flaky test treated as failure");
        if flaky_failure {
            self.record_earlier_attempt(name);
        }
        let reported = match event {
            Some("ok") => Reported::Passed,
            Some("failed") if reason == Some("time limit exceeded") => Reported::TimedOut,
            Some("failed" | "error" | "errored") => Reported::Failed,
            Some("ignored" | "skipped" | "disabled" | "notrun" | "not_run") => Reported::Skipped,
            Some("started") => {
                *self.running.entry(name.to_owned()).or_default() += 1;
                return Line::Event;
            }
            Some("timeout") => return Line::Event,
            other => {
                self.malformed
                    .push(format!("test `{name}` reported unknown event {other:?}"));
                return Line::Event;
            }
        };
        if !flaky_failure
            && reported != Reported::Skipped
            && !self.running.contains_key(name)
            && retry_suffix(name)
        {
            self.record_earlier_attempt(name);
        }
        if let Some(open) = self.running.get_mut(name) {
            *open -= 1;
            if *open == 0 {
                self.running.remove(name);
            }
        }
        let Some((prefix, test)) = name.split_once('$') else {
            self.malformed
                .push(format!("`{name}` names no test program"));
            return Line::Event;
        };
        // A case whose program is unknown gets an ID no real case has, `?` and the prefix, because
        // no crate name holds `?`: it shows as progress but never stands for a selected case.
        if test.trim().is_empty() {
            self.malformed
                .push("a test ended with an empty name".into());
            return Line::Event;
        }
        let candidates: Vec<String> = self
            .suites
            .get(prefix)
            .into_iter()
            .flat_map(|suite| &suite.binaries)
            .filter(|(_, state)| state.open)
            .map(|(id, _)| id.clone())
            .collect();
        if candidates.is_empty() {
            self.malformed
                .push(format!("test `{name}` ended without an open suite"));
        }
        let id = match candidates.as_slice() {
            [binary] => CaseId(format!("{binary} {test}")),
            _ => {
                self.unresolved = true;
                CaseId(format!("?{prefix} {test}"))
            }
        };
        let duration = v.get("exec_time").and_then(|value| {
            match value
                .as_f64()
                .and_then(|s| Duration::try_from_secs_f64(s).ok())
            {
                Some(duration) => Some(duration),
                None => {
                    self.malformed
                        .push(format!("test `{name}` supplied an invalid execution time"));
                    None
                }
            }
        });
        if let Some(suite) = self.suites.get_mut(prefix) {
            if self.first_failure.is_none()
                && matches!(reported, Reported::Failed | Reported::TimedOut)
            {
                self.first_failure = Some((prefix.to_owned(), suite.ends.len()));
            }
            suite.ends.push(End {
                test: test.to_owned(),
                reported,
                candidates,
                duration,
            });
        }
        if reported != Reported::Skipped && self.seen.insert(id.clone()) {
            self.cases.push(id.clone());
        }
        let mut r = CaseResult::new(id, reported, duration);
        if let Some(out) = v.get("stdout").and_then(Value::as_str) {
            r.output = out.to_owned();
        }
        Line::Case(r)
    }

    fn record_earlier_attempt(&mut self, name: &str) {
        self.malformed.push(format!(
            "stream reports an earlier attempt for test `{name}` with retries disabled"
        ));
    }
}

fn retry_suffix(name: &str) -> bool {
    // The nextest reporter appends #<attempt count> to a retried test's end only.
    // A literal test name ending in digits can also have an exact, unsuffixed start.
    name.split_once('$')
        .and_then(|(_, case)| case.rsplit_once('#'))
        .filter(|(_, count)| !count.starts_with(['0', '+']))
        .and_then(|(_, count)| count.parse::<u64>().ok())
        .is_some_and(|count| count > 1)
}

impl Suite {
    fn unstreamed_skips(&self, test: &str, rows: &[CaseResult]) -> usize {
        let reported = rows
            .iter()
            .filter(|row| {
                row.reported == Reported::Skipped
                    && row.id.name() == test
                    && row
                        .id
                        .group()
                        .is_some_and(|group| self.binaries.contains_key(group))
            })
            .map(|row| &row.id)
            .collect::<BTreeSet<_>>()
            .len();
        let streamed = self
            .ends
            .iter()
            .filter(|end| end.reported == Reported::Skipped && end.test == test)
            .count();
        reported.saturating_sub(streamed)
    }

    fn reconcile(
        &self,
        rows: &[CaseResult],
        budget: Option<Duration>,
        stopped: bool,
        check_totals: bool,
    ) -> Result<(), String> {
        let mut expected: BTreeMap<(&str, u8), Vec<&CaseResult>> = BTreeMap::new();
        let mut ignored = 0u64;
        for (id, binary) in &self.binaries {
            binary.consistent(stopped, check_totals)?;
            ignored = ignored
                .checked_add(binary.counts.ignored)
                .ok_or("suite ignored counts overflowed")?;
            let mut counts = Counts::default();
            for row in rows.iter().filter(|r| r.id.group() == Some(id)) {
                counts.observe(row.reported);
                expected
                    .entry((row.id.name(), outcome(row.reported)))
                    .or_default()
                    .push(row);
            }
            if counts.passed != binary.counts.passed || counts.failed != binary.counts.failed {
                return Err(format!(
                    "binary `{id}` closed with {:?}, but the report contains {counts:?}",
                    binary.counts
                ));
            }
        }
        self.matches_report(expected, ignored, budget)
    }

    fn matches_report<'a>(
        &'a self,
        mut expected: BTreeMap<(&'a str, u8), Vec<&'a CaseResult>>,
        ignored: u64,
        budget: Option<Duration>,
    ) -> Result<(), String> {
        let mut actual: BTreeMap<(&str, u8), Vec<&End>> = BTreeMap::new();
        let mut ignored_ends = 0;
        for end in &self.ends {
            if end.reported == Reported::Skipped {
                ignored_ends += 1;
            }
            actual
                .entry((end.test.as_str(), outcome(end.reported)))
                .or_default()
                .push(end);
        }
        if ignored_ends > ignored {
            return Err(
                "its streamed test ends disagree with its report or declared counts".into(),
            );
        }
        let skipped = outcome(Reported::Skipped);
        for (case, ends) in actual {
            let rows = expected
                .remove(&case)
                .ok_or("a streamed test end has no report row")?;
            if (case.1 != skipped && ends.len() != rows.len())
                || !match_candidates(&ends, &rows, budget)
            {
                return Err(format!(
                    "streamed ends for `{}` cannot be reconciled with their reported binaries and timings",
                    case.0
                ));
            }
        }
        // Nextest sometimes reports a skip only in JUnit. Every row for a case that
        // ran must have a matching stream end.
        if expected.keys().any(|(_, outcome)| *outcome != skipped) {
            return Err("a report row for a test that ran has no streamed end".into());
        }
        Ok(())
    }
}

fn match_candidates(ends: &[&End], rows: &[&CaseResult], budget: Option<Duration>) -> bool {
    if ends.len() > rows.len() {
        return false;
    }
    let mut matched = vec![None; rows.len()];
    for index in 0..ends.len() {
        if !assign(
            index,
            ends,
            rows,
            budget,
            &mut matched,
            &mut vec![false; rows.len()],
        ) {
            return false;
        }
    }
    true
}

fn assign(
    end: usize,
    ends: &[&End],
    rows: &[&CaseResult],
    budget: Option<Duration>,
    matched: &mut [Option<usize>],
    seen: &mut [bool],
) -> bool {
    for (i, row) in rows.iter().enumerate() {
        if seen[i] || !compatible(ends[end], row, budget) {
            continue;
        }
        seen[i] = true;
        if matched[i].is_none_or(|previous| assign(previous, ends, rows, budget, matched, seen)) {
            matched[i] = Some(end);
            return true;
        }
    }
    false
}

fn compatible(end: &End, row: &CaseResult, budget: Option<Duration>) -> bool {
    row.id
        .group()
        .is_some_and(|group| end.candidates.iter().any(|id| id == group))
        && (end.reported != Reported::Passed
            || !budget_conflict(end.duration, row.duration, budget))
}

fn outcome(reported: Reported) -> u8 {
    match reported {
        Reported::Passed => 0,
        Reported::Failed => 1,
        Reported::TimedOut => 2,
        Reported::Skipped => 3,
    }
}

/// An event as text, cut short, for a fault that names it.
fn short(v: &Value) -> String {
    let text = v.to_string();
    match text.char_indices().nth(200) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text,
    }
}

#[cfg(test)]
mod tests;
