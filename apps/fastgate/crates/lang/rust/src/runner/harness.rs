//! Parse the inventory and the completed single-case transcript emitted by libtest.

mod parallel;

use super::{
    cargo::{Binary, path_text},
    incomplete, pretty, remaining,
};
use fastgate_diag::Diagnostic;
use fastgate_exec::process::capture::MAX_OUTPUT;
use fastgate_run::case::{CaseId, CaseResult, Reported, output::Output};
use fastgate_run::contract::{Filter, RunCtx};
use fastgate_run::folder::Folder;
use fastgate_run::process::Captured;
use fastgate_workspace::config::project::RunIgnored;
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

const CASE_CAPTURE: usize = 4 * 1024 * 1024;
const CASE_OUTPUT: usize = 64 * 1024;
const OUTCOME_FILE: &str = "libtest-outcome";
const OUTCOME_LIMIT: usize = 64 * 1024;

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
    width: u32,
    deadline: Instant,
) -> fastgate_diag::Result<Inventory<'a>> {
    let mut inventory = Inventory {
        cases: Vec::new(),
        skipped: Vec::new(),
    };
    let mut listed = listed(ctx, binaries, width, deadline).into_iter();
    for binary in binaries {
        let mut next = || judged(ctx, binary, listed.next().flatten());
        let all = next()?;
        let ignored = next()?;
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

/// One listing call as it ended: its stderr, kept for the log, and its names or why it has none.
struct Listed {
    stderr: Vec<u8>,
    names: Result<BTreeSet<String>, String>,
}

/// Lists every binary twice, all cases and then the ignored ones, with up to `width` calls at
/// once. The result keeps that order: two slots per binary. A call that failed stops every later
/// call: one not yet started never starts, so its slot stays empty, and one already running is
/// stopped and gives an error. Only slots after a failure can be empty or stopped, and judging
/// ends at that failure, so neither is ever read.
fn listed(
    ctx: &RunCtx<'_>,
    binaries: &[Binary],
    width: u32,
    deadline: Instant,
) -> Vec<Option<fastgate_diag::Result<Listed>>> {
    let calls: Vec<_> = binaries
        .iter()
        .flat_map(|binary| [(binary, false), (binary, true)])
        .collect();
    let mut slots = parallel::in_order(calls.len(), width as usize, |index, stop| {
        let (binary, ignored) = calls[index];
        let result = list(ctx, binary, ignored, deadline, stop);
        let failed = !matches!(result, Ok(Listed { names: Ok(_), .. }));
        (result, failed)
    });
    if let Some(panicked) = slots.panic.take() {
        std::panic::resume_unwind(panicked);
    }
    slots.done
}

/// Notes a listing's stderr in the target's log, then gives its names. A listing is missing only
/// when a failed call before it kept it from starting, and a missing one is never an empty list.
fn judged(
    ctx: &RunCtx<'_>,
    binary: &Binary,
    listed: Option<fastgate_diag::Result<Listed>>,
) -> fastgate_diag::Result<BTreeSet<String>> {
    let listed = listed.ok_or_else(|| {
        incomplete(
            ctx,
            format!("{} did not finish listing its tests", binary.id),
        )
    })??;
    for line in String::from_utf8_lossy(&listed.stderr).lines() {
        ctx.launcher.note(line);
    }
    listed.names.map_err(|why| incomplete(ctx, why))
}

fn list(
    ctx: &RunCtx<'_>,
    binary: &Binary,
    ignored: bool,
    deadline: Instant,
    stop: &dyn Fn() -> bool,
) -> fastgate_diag::Result<Listed> {
    let mut args = vec![
        binary.executable.clone(),
        "--list".into(),
        "--format".into(),
        "terse".into(),
    ];
    if ignored {
        args.push("--ignored".into());
    }
    let launcher = ctx.launcher;
    let folder = launcher.native_case_folder(ctx.folder, "rust")?;
    let output = launcher.native_case(
        &binary.cwd,
        &folder,
        &args,
        &binary.env,
        remaining(ctx, deadline)?,
        MAX_OUTPUT,
        Some(stop),
    )?;
    let names = if output.exit != Some(0) || output.timed_out || output.leaked || output.survivors {
        Err(format!("{} did not finish listing its tests", binary.id))
    } else {
        names(&output.stdout).map_err(|why| format!("{}: {why}", binary.id))
    };
    Ok(Listed {
        stderr: output.stderr,
        names,
    })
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
    pub(super) fn fault(diagnostic: Diagnostic) -> Self {
        Self {
            row: None,
            faults: vec![diagnostic],
        }
    }

    pub(super) fn failed(&self) -> bool {
        self.faults.is_empty()
            && self
                .row
                .as_ref()
                .is_some_and(|row| matches!(row.reported, Reported::Failed | Reported::TimedOut))
    }
}

impl Case<'_> {
    pub(super) fn run(
        &self,
        ctx: &RunCtx<'_>,
        deadline: Instant,
        case_wrap: &[String],
    ) -> Completed {
        self.execute(ctx, deadline, case_wrap)
            .unwrap_or_else(|why| Completed::fault(*why))
    }

    fn execute(
        &self,
        ctx: &RunCtx<'_>,
        deadline: Instant,
        case_wrap: &[String],
    ) -> fastgate_diag::Result<Completed> {
        let launcher = ctx.launcher;
        let folder = launcher.native_case_folder(ctx.folder, "rust")?;
        let cap = ctx
            .case_cap()
            .expect("case caps are bounded")
            .min(remaining(ctx, deadline)?);
        // Stable libtest's deprecated logfile keeps the case verdict apart from stdout
        // inherited by subprocesses. The already-private case folder starts with an empty file.
        let outcome_path = path_text(ctx, &folder.path().join(OUTCOME_FILE))?;
        folder
            .new_file(OUTCOME_FILE)
            .map_err(|why| incomplete(ctx, why))?;
        let mut args = case_wrap.to_vec();
        args.extend([
            self.binary.executable.clone(),
            "--exact".into(),
            "--format".into(),
            "pretty".into(),
            "--color".into(),
            "never".into(),
            "--test-threads".into(),
            "1".into(),
            "--show-output".into(),
            "--logfile".into(),
            outcome_path,
        ]);
        if self.ignored {
            args.push("--include-ignored".into());
        }
        args.extend(["--".into(), self.name.clone()]);
        let mut environment = self.binary.env.clone();
        environment.push(("RUST_TEST_NOCAPTURE".into(), "0".into()));
        let output = launcher.native_case(
            &self.binary.cwd,
            &folder,
            &args,
            &environment,
            cap,
            CASE_CAPTURE,
            None,
        )?;
        let forced = output.leaked || output.survivors;
        let captures = Captured {
            end: fastgate_run::process::Ended {
                exit: output.exit,
                signal: None,
                killed: output.timed_out,
                wall: output.wall,
            },
            stdout: output.stdout,
            stderr: output.stderr,
        };
        let mut row = self.parse(ctx, &folder, captures, forced)?;
        row.cpu = output.cpu;
        row.peak_bytes = output.peak_bytes;
        folder
            .remove(OUTCOME_FILE)
            .map_err(|why| incomplete(ctx, why))?;
        if row.reported != Reported::Passed {
            launcher.note(&row.log_block());
        }
        Ok(Completed {
            row: Some(row),
            faults: Vec::new(),
        })
    }

    fn parse(
        &self,
        ctx: &RunCtx<'_>,
        folder: &Folder,
        output: Captured,
        forced_retirement: bool,
    ) -> fastgate_diag::Result<CaseResult> {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stderr = stderr
            .strip_prefix("warning: `--logfile` is deprecated")
            .map_or(stderr.as_ref(), |rest| {
                rest.strip_prefix("\r\n")
                    .or_else(|| rest.strip_prefix('\n'))
                    .unwrap_or(rest)
            });
        let wall = output.end.wall;
        let (reported, duration) = if output.end.killed {
            (Reported::TimedOut, Some(wall))
        } else {
            let record = folder
                .read_bounded(OUTCOME_FILE, OUTCOME_LIMIT)
                .map_err(|why| incomplete(ctx, why))?
                .unwrap_or_default();
            let reported = witness(&self.name, &record, output.end.exit).map_err(|why| {
                let details = retained(&stdout, stderr).0;
                incomplete(ctx, format!("test {}: {why}\n{details}", self.id))
            })?;
            let budget = match reported {
                Reported::Passed if !forced_retirement => ctx.run.budget,
                _ => None,
            };
            let duration = case_summary(&stdout, reported)
                .and_then(|summary| measured(&summary, wall, budget));
            (reported, duration)
        };
        let mut row = CaseResult::new(self.id.clone(), reported, duration);
        row.retries = Some(0);
        row.within_budget =
            reported == Reported::Passed && ctx.run.budget.is_some_and(|budget| wall <= budget);
        if forced_retirement && reported != Reported::TimedOut {
            row.reported = Reported::Failed;
            row.message = Some("the test left processes running and fastgate killed them".into());
        }
        if row.reported != Reported::Passed {
            (row.output, row.output_bytes_dropped) = retained(&stdout, stderr);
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

fn witness(name: &str, record: &[u8], exit: Option<i32>) -> Result<Reported, &'static str> {
    if record.is_empty() {
        return Err("libtest did not write the --logfile verdict witness");
    }
    let text = std::str::from_utf8(record).map_err(|_| "libtest's outcome was not UTF-8")?;
    if !text.ends_with('\n') {
        return Err("libtest did not complete an outcome record");
    }
    let mut rows = text.lines();
    let (status, case) = rows
        .next()
        .and_then(|line| line.split_once(' '))
        .ok_or("libtest did not report the requested case")?;
    if case != name || rows.next().is_some() {
        return Err("libtest did not report exactly the requested case");
    }
    match (status, exit) {
        ("ok", Some(0)) => Ok(Reported::Passed),
        ("failed", Some(101)) => Ok(Reported::Failed),
        _ => Err("libtest's exit and outcome did not agree"),
    }
}

fn case_summary(stdout: &str, reported: Reported) -> Option<pretty::Summary> {
    let mut summary_lines = stdout
        .lines()
        .filter(|line| line.starts_with("test result: "));
    let summary = pretty::summary(summary_lines.next()?).ok()??;
    // Nested harnesses may print their own summaries on the same inherited stdout.
    // When this happens the outcome file still proves the case, but stdout proves no time.
    if summary_lines.next().is_some() || summary.ignored != 0 || summary.measured != 0 {
        return None;
    }
    match (reported, summary.passed, summary.failed) {
        (Reported::Passed, 1, 0) | (Reported::Failed, 0, 1) => Some(summary),
        _ => None,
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
    fn a_natural_exit_requires_one_complete_outcome_for_the_exact_case() {
        assert_eq!(
            witness("foo::bar", b"ok foo::bar\n", Some(0)),
            Ok(Reported::Passed)
        );
        assert_eq!(
            witness("foo::bar", b"failed foo::bar\n", Some(101)),
            Ok(Reported::Failed)
        );
        assert!(witness("foo::bar", b"", Some(0)).is_err());
        assert!(witness("foo::bar", b"ok foo::bar", Some(0)).is_err());
        assert!(witness("foo::bar", b"ignored foo::bar\n", Some(0)).is_err());
        assert!(witness("foo::bar", b"failed foo::bar\n", Some(0)).is_err());
        assert!(witness("foo", b"ok foo::bar\n", Some(0)).is_err());
        assert!(witness("foo::bar", b"ok foo::bar\nok another\n", Some(0)).is_err());
    }

    #[test]
    fn nested_harness_output_cannot_replace_the_outer_outcome_or_supply_its_time() {
        let outer = "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 2 filtered out; finished in 0.03s";
        let noise = format!(
            "running 1 test\ntest outer ... \nrunning 1 test\ntest nested ... ok\n{outer}\nok\n{outer}\n"
        );
        assert_eq!(
            witness("outer", b"ok outer\n", Some(0)),
            Ok(Reported::Passed)
        );
        assert!(witness("outer", b"", Some(0)).is_err());
        assert!(case_summary(&noise, Reported::Passed).is_none());
        assert_eq!(
            case_summary(outer, Reported::Passed).unwrap().elapsed,
            Duration::from_millis(30)
        );
    }
}
