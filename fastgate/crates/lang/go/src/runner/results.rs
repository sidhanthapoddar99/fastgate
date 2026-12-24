//! Keep terminal events for top-level cases. The package and parent test account for subtests.

use super::protocol::{self, Event, Packages};
use crate::lists::Saving;
use fastgate_run::case::output::Output;
use fastgate_run::running::Running;
use fastgate_run::{CaseId, CaseResult, Replay, Reported, contract::ResultSink};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};

const OUTPUT_LIMIT: usize = 8 * 1024;
/// How Go names the signals that a test program gets for what it did itself. Any other can come
/// from outside, such as the kill of a machine out of memory.
const OWN_SIGNALS: [&str; 9] = [
    "abort trap",
    "aborted",
    "bad system call",
    "bus error",
    "floating point exception",
    "illegal instruction",
    "segmentation fault",
    "trace/BPT trap",
    "trace/breakpoint trap",
];

#[derive(Default)]
pub(super) struct Results {
    /// Every case that started, also one with no end.
    pub cases: Vec<CaseId>,
    pub rows: Vec<CaseResult>,
    pub packages: Packages,
    pub fault: Option<String>,
    /// Packages that passed although their test program ran no case and did not say so.
    pub silent: Vec<String>,
    /// The cases that a crash of their package kept from a result, where a failed case explains
    /// the crash.
    pub cut: Vec<CaseId>,
    /// When Go saved the results of each package that ran and passed.
    pub savings: Vec<Saving>,
    /// The packages that have started and not ended.
    open: BTreeMap<String, Open>,
    /// The cases of packages that Go answered from an earlier run, until that answer is taken.
    replayed: BTreeMap<String, Vec<CaseResult>>,
    failed: BTreeSet<String>,
    output: BTreeMap<CaseId, Output<OUTPUT_LIMIT>>,
    /// Who else hears which cases run. One that called `t.Parallel` does not, until it goes on.
    running: Option<Arc<Running>>,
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
    /// The cases that called `t.Parallel` and wait for the others.
    paused: BTreeSet<CaseId>,
    /// Go named the case that panicked, so no other one is to blame.
    panicked: bool,
    /// The signal that Go names as the last thing its cases said.
    signal: Option<String>,
    ended: BTreeMap<CaseId, CaseResult>,
    failed: BTreeSet<CaseId>,
    ran_a_case: bool,
    /// Go gave the time of a run, not `(cached)`. Without a word from Go, the package counts as
    /// replayed, which is the side that looks closer.
    timed: bool,
    /// When Go began to save its result.
    saving: Option<u64>,
    no_tests: bool,
}

impl Open {
    /// Keeps one run of a case, or gives back the row of its first failure.
    fn end(&mut self, row: CaseResult) -> Option<CaseResult> {
        self.running.remove(&row.id);
        self.paused.remove(&row.id);
        self.panicked |= row.reported == Reported::Failed
            && row.output.lines().any(|line| line.starts_with("panic: "));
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
        let unfinished: Vec<CaseId> = (self.running.into_iter().chain(self.paused))
            .filter(|case| !self.failed.contains(case))
            .collect();
        self.ended.retain(|case, _| !unfinished.contains(case));
        (unfinished, self.ended.into_values().collect())
    }
}

impl Results {
    /// Tells `running` of each case that starts and ends.
    pub(super) fn telling(running: &Arc<Running>) -> Self {
        Self {
            running: Some(Arc::clone(running)),
            ..Self::default()
        }
    }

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
            open.saving = event.in_minute().filter(|_| open.timed);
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
            let signal = text.trim_end().strip_prefix("signal: ").map(str::to_owned);
            self.open.entry(event.package).or_default().signal = signal;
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
                self.tell(|running| running.began(id.clone()));
                let open = self.open.entry(event.package).or_default();
                open.ran_a_case = true;
                open.running.insert(id);
                return Ok(());
            }
            "pause" | "cont" => {
                self.tell(|running| match event.action.as_str() {
                    "pause" => running.ended(&id),
                    _ => running.began(id.clone()),
                });
                let open = self.open.entry(event.package).or_default();
                let (from, to) = match event.action.as_str() {
                    "pause" => (&mut open.running, &mut open.paused),
                    _ => (&mut open.paused, &mut open.running),
                };
                to.extend(from.take(&id));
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
        self.tell(|running| running.ended(&id));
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
        let mut open = self.open.remove(&event.package).unwrap_or_default();
        self.tell(|running| open.running.iter().for_each(|id| running.cut(id)));
        let passed = event.action == "pass";
        let crashed = !passed && self.crashed(&mut open, &event.package, sink);
        if passed && !open.ran_a_case && !open.no_tests {
            self.silent.push(event.package.clone());
        }
        let replayed = passed && !open.timed;
        let saving = open.saving.zip(event.in_minute());
        self.savings.extend(saving.filter(|_| passed));
        let (unfinished, ended) = open.close();
        if replayed {
            self.replayed.insert(event.package.clone(), ended);
        } else {
            self.take(ended, sink);
        }
        let left = if crashed {
            &mut self.cut
        } else {
            &mut self.cases
        };
        left.extend(unfinished.iter().cloned());
        match unfinished.first() {
            Some(case) if passed => Err(format!(
                "Go passed package {} and gave no final result for its case {}",
                event.package,
                case.name()
            )),
            _ => Ok(()),
        }
    }

    /// Whether a failed case explains why the test program of a failed package ended before all its
    /// cases did. The cases that ran at that moment fail, unless Go named the one that panicked or
    /// something outside may have ended the program.
    fn crashed(&mut self, open: &mut Open, package: &str, sink: &mut dyn ResultSink) -> bool {
        let signal = open.signal.take();
        let own = |signal: &String| OWN_SIGNALS.iter().any(|name| signal.starts_with(name));
        if signal.as_ref().is_some_and(|signal| !own(signal)) {
            return false;
        }
        if open.panicked {
            return true;
        }
        let mut running = std::mem::take(&mut open.running);
        running.retain(|id| !open.failed.contains(id));
        let how = signal.map_or(String::new(), |signal| {
            format!(" with the signal `{signal}`")
        });
        let beside = match running.len() {
            0 | 1 => String::new(),
            cases => format!(", beside {} others", cases - 1),
        };
        let mut rows = Vec::new();
        for id in running {
            let mut row = CaseResult::new(id, Reported::Failed, None);
            row.retries = Some(0);
            row.message = Some(format!(
                "the test program ended{how} while this case ran{beside}"
            ));
            let output = self.output.remove(&row.id).unwrap_or_default();
            (row.output, row.output_bytes_dropped) = output.finish();
            // A run of it before this one may have passed.
            rows.extend(open.end(row));
        }
        let crashed = !rows.is_empty();
        if crashed {
            self.failed.insert(package.to_owned());
        }
        self.take(rows, sink);
        crashed
    }

    fn tell(&self, what: impl FnOnce(&Running)) {
        if let Some(running) = &self.running {
            what(running);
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
                row.replayed = Replay::Tool;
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
