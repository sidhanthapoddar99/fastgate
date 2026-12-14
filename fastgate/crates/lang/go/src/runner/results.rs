//! Keep terminal events for top-level cases. The package and parent test account for subtests.

use super::protocol::{self, Event, Packages};
use fastgate_run::case::output::Output;
use fastgate_run::{CaseId, CaseResult, Reported, contract::ResultSink};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

const OUTPUT_LIMIT: usize = 8 * 1024;

#[derive(Default)]
pub(super) struct Results {
    /// Every case that started, also one with no end.
    pub cases: Vec<CaseId>,
    pub rows: Vec<CaseResult>,
    pub packages: Packages,
    pub fault: Option<String>,
    /// Packages that passed although their test program ran no case and did not say so.
    pub silent: Vec<String>,
    /// The packages that have started and not ended.
    open: BTreeMap<String, Open>,
    /// The cases of packages that Go answered from an earlier run, until that answer is taken.
    replayed: BTreeMap<String, Vec<CaseResult>>,
    failed: BTreeSet<String>,
    output: BTreeMap<CaseId, Output<OUTPUT_LIMIT>>,
}

/// A package between its start and its end. Its passes wait for the end, which says whether they
/// are of this run. A failure is always of this run, because Go keeps none.
///
/// A package can run its cases more than once: `TestMain` may call `m.Run` for each setting it
/// tries, and `-cpu` repeats them for each width. They are one case here, with the time of its
/// longest run. It passes only when no run of it failed or is missing its end.
#[derive(Default)]
struct Open {
    running: BTreeSet<CaseId>,
    ended: BTreeMap<CaseId, CaseResult>,
    failed: BTreeSet<CaseId>,
    ran_a_case: bool,
    /// Go gave the time of a run, not `(cached)`. Without a word from Go, the package counts as
    /// replayed, which is the side that looks closer.
    timed: bool,
    no_tests: bool,
}

impl Open {
    /// Keeps one run of a case, or gives back the row of its first failure.
    fn end(&mut self, row: CaseResult) -> Option<CaseResult> {
        self.running.remove(&row.id);
        self.ran_a_case = true;
        if row.reported == Reported::Failed {
            self.ended.remove(&row.id);
            return self.failed.insert(row.id.clone()).then_some(row);
        }
        if !self.failed.contains(&row.id) {
            let kept = self.ended.entry(row.id.clone()).or_insert(row.clone());
            kept.duration = kept.duration.max(row.duration);
            if row.reported == Reported::Passed {
                kept.reported = Reported::Passed;
            }
        }
        None
    }

    /// The cases with a run that never ended and no failure, and the results of the others.
    fn close(mut self) -> (Vec<CaseId>, Vec<CaseResult>) {
        let unfinished: Vec<CaseId> = (self.running.into_iter())
            .filter(|case| !self.failed.contains(case))
            .collect();
        self.ended.retain(|case, _| !unfinished.contains(case));
        (unfinished, self.ended.into_values().collect())
    }
}

impl Results {
    pub(super) fn line(
        &mut self,
        line: &str,
        sink: &mut dyn ResultSink,
        redact: &dyn Fn(&str) -> String,
    ) -> bool {
        if let Err(why) = self.read(line, sink, redact) {
            self.fault.get_or_insert(why);
        }
        true
    }

    fn read(
        &mut self,
        line: &str,
        sink: &mut dyn ResultSink,
        redact: &dyn Fn(&str) -> String,
    ) -> Result<(), String> {
        let event = protocol::read(line)?;
        self.packages.event(&event)?;
        if !event.test.is_empty() {
            return self.case(event, sink, redact);
        }
        if let Some(line) = event.passed_line() {
            let open = self.open.entry(event.package.clone()).or_default();
            open.timed = !line.starts_with("(cached)");
            open.no_tests = line.contains("[no tests to run]");
        } else if matches!(event.action.as_str(), "pass" | "fail" | "skip") {
            return self.package_end(&event, sink);
        }
        Ok(())
    }

    fn case(
        &mut self,
        event: Event,
        sink: &mut dyn ResultSink,
        redact: &dyn Fn(&str) -> String,
    ) -> Result<(), String> {
        if event.package.is_empty() {
            return Err("Go reported a test with no package".into());
        }
        let top = event.test.split('/').next().expect("test name");
        if top.starts_with("Benchmark") {
            return Ok(());
        }
        let id = CaseId(format!("{} {top}", event.package));
        if event.action == "output" {
            let text = redact(&event.output);
            self.output.entry(id).or_default().push(&text);
            return Ok(());
        }
        if top != event.test {
            return Ok(());
        }
        let reported = match event.action.as_str() {
            "pass" => Reported::Passed,
            "fail" => Reported::Failed,
            "skip" => Reported::Skipped,
            "run" => {
                let open = self.open.entry(event.package).or_default();
                open.ran_a_case = true;
                open.running.insert(id);
                return Ok(());
            }
            _ => return Ok(()),
        };
        self.case_end(event, id, reported, sink);
        Ok(())
    }

    fn case_end(
        &mut self,
        event: Event,
        id: CaseId,
        reported: Reported,
        sink: &mut dyn ResultSink,
    ) {
        let duration = event
            .elapsed
            .and_then(|elapsed| Duration::try_from_secs_f64(elapsed).ok());
        let output = self.output.remove(&id);
        let mut row = CaseResult::new(id, reported, duration);
        // Go runs no case again by itself.
        row.retries = Some(0);
        if reported == Reported::Failed {
            self.failed.insert(event.package.clone());
            (row.output, row.output_bytes_dropped) = output.unwrap_or_default().finish();
        }
        let failure = self.open.entry(event.package).or_default().end(row);
        self.take(failure.into_iter().collect(), sink);
    }

    fn package_end(&mut self, event: &Event, sink: &mut dyn ResultSink) -> Result<(), String> {
        let open = self.open.remove(&event.package).unwrap_or_default();
        let passed = event.action == "pass";
        if passed && !open.ran_a_case && !open.no_tests {
            self.silent.push(event.package.clone());
        }
        let replayed = passed && !open.timed;
        let (unfinished, ended) = open.close();
        if replayed {
            self.replayed.insert(event.package.clone(), ended);
        } else {
            self.take(ended, sink);
        }
        self.cases.extend(unfinished.iter().cloned());
        match unfinished.first() {
            Some(case) if passed => Err(format!(
                "Go passed package {} and gave no final result for its case {}",
                event.package,
                case.name()
            )),
            _ => Ok(()),
        }
    }

    fn take(&mut self, rows: Vec<CaseResult>, sink: &mut dyn ResultSink) {
        for row in rows {
            sink.case(row.clone());
            self.cases.push(row.id.clone());
            self.rows.push(row);
        }
    }

    /// Keeps what the packages that never ended had shown. Go is gone, so no end comes.
    pub(super) fn stop(&mut self, sink: &mut dyn ResultSink) {
        for open in std::mem::take(&mut self.open).into_values() {
            let (unfinished, ended) = open.close();
            self.cases.extend(unfinished);
            self.take(ended, sink);
        }
    }

    /// The packages that Go answered from an earlier run and whose answer is not taken yet, each
    /// with the time of its slowest case.
    pub(super) fn replayed(&self) -> impl Iterator<Item = (&str, Duration)> {
        self.replayed.iter().map(|(package, rows)| {
            let times = rows.iter().filter_map(|row| row.duration);
            (package.as_str(), times.max().unwrap_or_default())
        })
    }

    /// Whether a package ran and passed, so Go may have saved its result.
    pub(super) fn saved(&self) -> bool {
        self.packages
            .passed()
            .any(|package| !self.replayed.contains_key(package))
    }

    /// Drops Go's answer for `package`, because it runs again.
    pub(super) fn withdraw(&mut self, package: &str) {
        self.replayed.remove(package);
        self.silent.retain(|name| name != package);
        self.packages.reopen(package);
    }

    /// Whether Go's answer for `package` holds a case, which can show that the package rested.
    pub(super) fn answers_a_case(&self, package: &str) -> bool {
        let rows = self.replayed.get(package);
        rows.is_some_and(|rows| !rows.is_empty())
    }

    /// Marks the answers of the packages that `wide` names as not proved by this run, and names
    /// those packages.
    pub(super) fn rest(&mut self, wide: impl Fn(&str) -> bool) -> Vec<String> {
        let rested = self
            .replayed
            .iter_mut()
            .filter(|(package, _)| wide(package));
        rested
            .map(|(package, rows)| {
                rows.iter_mut().for_each(|row| row.rested = true);
                package.clone()
            })
            .collect()
    }

    /// Takes the answers that are left. Each case keeps the time of its real run.
    pub(super) fn settle(&mut self, sink: &mut dyn ResultSink) {
        for mut rows in std::mem::take(&mut self.replayed).into_values() {
            for row in &mut rows {
                row.replayed = true;
            }
            self.take(rows, sink);
        }
    }

    pub(super) fn unexplained_failure(&self) -> Option<&str> {
        self.packages
            .failed()
            .find(|name| !self.failed.contains(*name))
    }
}

#[cfg(test)]
mod tests;
