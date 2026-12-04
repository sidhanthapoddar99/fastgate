//! Parse the inventory and the completed single-case transcript emitted by libtest.

use super::{cargo::Binary, incomplete, pretty, remaining};
use crate::case::{CaseId, CaseResult, Reported, output::Output};
use crate::contract::{Filter, RunCtx};
use crate::process::{Captured, Launcher, Retire};
use fastgate_config::project::RunIgnored;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_process::process::capture::MAX_OUTPUT;
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

const CASE_CAPTURE: usize = 4 * 1024 * 1024;
const CASE_OUTPUT: usize = 64 * 1024;

pub(super) struct Case<'a> {
    pub id: CaseId,
    pub binary: &'a Binary,
    name: String,
    ignored: bool,
}

pub(super) struct Inventory<'a> {
    pub cases: Vec<Case<'a>>,
    pub skipped: Vec<CaseResult>,
}

pub(super) fn discover<'a>(
    ctx: &RunCtx<'_>,
    binaries: &'a [Binary],
    mode: RunIgnored,
    configured_filter: Option<&str>,
    filter: Option<&Filter>,
    deadline: Instant,
) -> fastgate_diag::Result<Inventory<'a>> {
    let mut inventory = Inventory {
        cases: Vec::new(),
        skipped: Vec::new(),
    };
    for binary in binaries {
        let launcher = ctx.launcher.for_case(&binary.cwd, ctx.folder, deadline)?;
        let all = list(ctx, &launcher, binary, false, deadline)?;
        let ignored = list(ctx, &launcher, binary, true, deadline)?;
        let finished = launcher.finish();
        if let Some(why) = finished.faults.into_iter().next() {
            return Err(Box::new(why));
        }
        if finished.retire != Retire::Clean {
            return Err(incomplete(
                ctx,
                format!("the inventory for {} left a process running", binary.id),
            ));
        }
        if !ignored.is_subset(&all) {
            return Err(incomplete(
                ctx,
                format!(
                    "the ignored inventory for {} differs from its test list",
                    binary.id
                ),
            ));
        }
        for name in all {
            if configured_filter.is_some_and(|filter| !name.contains(filter)) {
                continue;
            }
            let id = CaseId(format!("{} {name}", binary.id));
            let ignored = ignored.contains(&name);
            match (ignored, &mode) {
                (true, RunIgnored::Default) => {
                    if filter.is_none_or(|filter| filter.matches(&id)) {
                        inventory
                            .skipped
                            .push(CaseResult::new(id, Reported::Skipped, None));
                    }
                }
                (false, RunIgnored::Only) => {}
                _ => inventory.cases.push(Case {
                    id,
                    binary,
                    name,
                    ignored,
                }),
            }
        }
    }
    Ok(inventory)
}

fn list(
    ctx: &RunCtx<'_>,
    launcher: &Launcher,
    binary: &Binary,
    ignored: bool,
    deadline: Instant,
) -> fastgate_diag::Result<BTreeSet<String>> {
    let mut args = vec![
        binary.executable.clone(),
        "--list".into(),
        "--format".into(),
        "terse".into(),
    ];
    if ignored {
        args.push("--ignored".into());
    }
    let output = launcher.run_bounded(&args, &binary.env, remaining(ctx, deadline)?, MAX_OUTPUT)?;
    if launcher.freeze()? != Retire::Clean {
        return Err(incomplete(
            ctx,
            format!("listing {} left a process running", binary.id),
        ));
    }
    for line in String::from_utf8_lossy(&output.stderr).lines() {
        launcher.note(line);
    }
    if output.end.exit != Some(0) || output.end.killed {
        return Err(incomplete(
            ctx,
            format!("{} did not finish listing its tests", binary.id),
        ));
    }
    names(&output.stdout).map_err(|why| incomplete(ctx, format!("{}: {why}", binary.id)))
}

fn names(bytes: &[u8]) -> Result<BTreeSet<String>, &'static str> {
    let text = std::str::from_utf8(bytes).map_err(|_| "the test inventory was not UTF-8")?;
    let mut names = BTreeSet::new();
    for line in text.lines() {
        let (name, kind) = line
            .rsplit_once(": ")
            .ok_or("unrecognized libtest inventory line")?;
        if name.is_empty() || name.chars().any(char::is_control) {
            return Err("libtest gave an invalid case name");
        }
        match kind {
            "test" if names.insert(name.to_owned()) => {}
            "test" => return Err("libtest listed a case twice"),
            "benchmark" => {}
            _ => return Err("libtest listed an unsupported case kind"),
        }
    }
    Ok(names)
}

pub(super) struct Completed {
    pub row: Option<CaseResult>,
    pub faults: Vec<Diagnostic>,
}

impl Completed {
    pub fn fault(diagnostic: Diagnostic) -> Self {
        Self {
            row: None,
            faults: vec![diagnostic],
        }
    }

    pub fn failed(&self) -> bool {
        self.faults.is_empty()
            && self
                .row
                .as_ref()
                .is_some_and(|row| matches!(row.reported, Reported::Failed | Reported::TimedOut))
    }
}

impl Case<'_> {
    pub fn run(&self, ctx: &RunCtx<'_>, deadline: Instant) -> Completed {
        match self.prepare(ctx, deadline) {
            Ok((launcher, cap)) => self.execute(ctx, &launcher, cap),
            Err(why) => Completed::fault(*why),
        }
    }

    fn prepare(
        &self,
        ctx: &RunCtx<'_>,
        deadline: Instant,
    ) -> fastgate_diag::Result<(Launcher, Duration)> {
        let launcher = ctx
            .launcher
            .for_case(&self.binary.cwd, ctx.folder, deadline)?;
        let cap = ctx
            .case_cap()
            .expect("case caps are bounded")
            .min(remaining(ctx, deadline)?);
        Ok((launcher, cap))
    }

    fn execute(&self, ctx: &RunCtx<'_>, launcher: &Launcher, cap: Duration) -> Completed {
        let mut args = vec![
            self.binary.executable.clone(),
            "--exact".into(),
            "--format".into(),
            "pretty".into(),
            "--color".into(),
            "never".into(),
            "--test-threads".into(),
            "1".into(),
            "--show-output".into(),
        ];
        if self.ignored {
            args.push("--include-ignored".into());
        }
        args.extend(["--".into(), self.name.clone()]);
        let mut environment = self.binary.env.clone();
        environment.push(("RUST_TEST_NOCAPTURE".into(), "0".into()));
        let output = launcher.run_bounded(&args, &environment, cap, CASE_CAPTURE);
        let finished = launcher.finish();
        let mut faults = finished.faults;
        if finished.retire == Retire::Unknown {
            faults.push(Diagnostic::error(
                &code::INTERRUPTED,
                format!("test {} did not prove that its process tree ended", self.id),
            ));
        }
        let row = output
            .and_then(|output| self.parse(ctx, output, finished.retire == Retire::Killed))
            .map_err(|why| faults.push(*why))
            .ok()
            .filter(|_| finished.retire != Retire::Unknown);
        if let Some(row) = &row
            && row.reported != Reported::Passed
        {
            launcher.note(&row.log_block());
        }
        Completed { row, faults }
    }

    fn parse(
        &self,
        ctx: &RunCtx<'_>,
        output: Captured,
        forced_retirement: bool,
    ) -> fastgate_diag::Result<CaseResult> {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let (reported, duration) = if output.end.killed {
            (Reported::TimedOut, Some(output.end.wall))
        } else {
            let (reported, summary) =
                witness(&self.name, &stdout, output.end.exit).map_err(|why| {
                    let details = retained(&stdout, &stderr).0;
                    incomplete(ctx, format!("test {}: {why}\n{details}", self.id))
                })?;
            let budget = match reported {
                Reported::Passed if !forced_retirement => ctx.run.budget,
                _ => None,
            };
            (reported, measured(&summary, output.end.wall, budget))
        };
        let mut row = CaseResult::new(self.id.clone(), reported, duration);
        row.retries = Some(0);
        if forced_retirement && reported != Reported::TimedOut {
            row.reported = Reported::Failed;
            row.message = Some("the test left processes running and fastgate killed them".into());
        }
        if row.reported != Reported::Passed {
            (row.output, row.output_bytes_dropped) = retained(&stdout, &stderr);
        }
        if reported == Reported::TimedOut {
            row.message = Some("the test process reached its time cap".into());
        }
        Ok(row)
    }
}

fn retained(stdout: &str, stderr: &str) -> (String, usize) {
    let mut output = Output::<CASE_OUTPUT>::default();
    output.push(stdout);
    if !stdout.is_empty() && !stdout.ends_with('\n') && !stderr.is_empty() {
        output.push("\n");
    }
    output.push(stderr);
    output.finish()
}

fn measured(
    summary: &pretty::Summary,
    wall: Duration,
    budget: Option<Duration>,
) -> Option<Duration> {
    let elapsed = summary.elapsed.min(wall);
    let precision = summary.elapsed_upper.saturating_sub(summary.elapsed);
    let slowest = summary.elapsed_upper.min(wall);
    let fastest = elapsed.saturating_sub(precision);
    // Stable libtest rounds its suite timing. Keep that value for history, but refuse to
    // decide a pass when rounding could put it on either side of the budget.
    (!budget.is_some_and(|budget| (fastest..slowest).contains(&budget))).then_some(elapsed)
}

fn witness(
    name: &str,
    stdout: &str,
    exit: Option<i32>,
) -> Result<(Reported, pretty::Summary), &'static str> {
    let ready = format!("test {name} ... ");
    let should_panic = format!("test {name} - should panic ... ");
    let mut started = false;
    let mut reported = None;
    let mut summary = None;
    for line in stdout.lines() {
        if let Some(count) = pretty::suite_size(line)? {
            if started || count != 1 {
                return Err("libtest did not start exactly one test");
            }
            started = true;
        } else if let Some(status) = line
            .strip_prefix(&ready)
            .or_else(|| line.strip_prefix(&should_panic))
        {
            if !started || reported.is_some() {
                return Err("libtest repeated the test outcome or reported it before the suite");
            }
            reported = Some(match status {
                "ok" => Reported::Passed,
                "FAILED" => Reported::Failed,
                _ => return Err("libtest did not run the requested case to a verdict"),
            });
        } else if let Some(counts) = pretty::summary(line)? {
            if reported.is_none() || summary.replace(counts).is_some() {
                return Err("libtest did not give one summary after the requested case");
            }
        } else if reported.is_none() && line.starts_with("test ") {
            return Err("libtest reported a different case");
        }
    }
    let (Some(reported), Some(summary)) = (reported, summary) else {
        return Err("libtest did not prove that the requested case ran");
    };
    if summary.ignored != 0 || summary.measured != 0 {
        return Err("libtest reported an ignored case or benchmark instead of a verdict");
    }
    match (reported, exit, summary.passed, summary.failed) {
        (Reported::Passed, Some(0), 1, 0) | (Reported::Failed, Some(101), 0, 1) => {
            Ok((reported, summary))
        }
        _ => Err("libtest's exit, exact case, and summary did not agree"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inventory_keeps_qualified_labels_and_rejects_duplicate_rows() {
        let inventory = names(b"a::b: test\nlong bench: benchmark\n").unwrap();
        assert_eq!(inventory, BTreeSet::from(["a::b".to_owned()]));
        assert!(names(b"a: test\na: test\n").is_err());
        assert!(names(b"running 0 tests\n").is_err());
    }

    #[test]
    fn rounded_time_cannot_pass_a_budget_inside_its_uncertainty() {
        let line = "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.03s";
        let summary = pretty::summary(line).unwrap().unwrap();
        let wall = Duration::from_millis(55);
        let elapsed = Duration::from_millis(30);
        assert_eq!(
            measured(&summary, wall, Some(Duration::from_millis(35))),
            None
        );
        assert_eq!(
            measured(&summary, wall, Some(Duration::from_millis(45))),
            Some(elapsed)
        );
        assert_eq!(
            measured(&summary, wall, Some(Duration::from_millis(15))),
            Some(elapsed)
        );
        assert_eq!(measured(&summary, elapsed, Some(elapsed)), Some(elapsed));
    }

    #[test]
    fn a_clean_exit_requires_the_named_case_and_one_passing_result() {
        let pass = "running 1 test\ntest foo::bar ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 2 filtered out; finished in 0.03s\n";
        let (reported, summary) = witness("foo::bar", pass, Some(0)).unwrap();
        assert_eq!(reported, Reported::Passed);
        assert_eq!(summary.elapsed, Duration::from_millis(30));
        let panics = pass.replace(" ... ok", " - should panic ... ok");
        assert_eq!(
            witness("foo::bar", &panics, Some(0)).unwrap().0,
            Reported::Passed
        );
        assert!(witness("foo", &panics, Some(0)).is_err());
        assert!(witness("foo", pass, Some(0)).is_err());
        assert!(witness("foo::bar", pass, Some(101)).is_err());
        assert!(
            witness(
                "foo::bar",
                &pass.replace("running 1 test", "running 0 tests"),
                Some(0)
            )
            .is_err()
        );
        assert!(witness("foo::bar", &pass.replace("... ok", "... ignored"), Some(0)).is_err());
    }
}
