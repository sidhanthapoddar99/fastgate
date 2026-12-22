//! Parse the inventory and the completed single-case transcript emitted by libtest.

mod died;
mod libtest;
mod mimic;
mod parallel;
mod prefixes;

use super::pool::slots::{Ended, Member};
use super::{
    cargo::{Binary, path_text},
    incomplete, pretty, remaining,
};
use fastgate_base::fs::claimed::Claimed as Folder;
use fastgate_diag::Diagnostic;
use fastgate_exec::process::capture::MAX_OUTPUT;
use fastgate_run::case::{CaseId, CaseResult, Reported, output::Output};
use fastgate_run::contract::{Filter, RunCtx};
use fastgate_run::database::{Copy, Launched, Session, TargetDatabase};
use fastgate_run::process::{Captured, NativeCase};
use fastgate_workspace::config::project::RunIgnored;
use libtest::{case_summary, witness};
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

const CASE_CAPTURE: usize = 4 * 1024 * 1024;
const CASE_OUTPUT: usize = 64 * 1024;
const OUTCOME_FILE: &str = "libtest-outcome";
/// A harness may write the whole text of a failure to its log file.
const OUTCOME_LIMIT: usize = CASE_CAPTURE;

pub(super) struct Case {
    pub id: CaseId,
    pub binary: Arc<Binary>,
    name: String,
    ignored: bool,
}

#[derive(Default)]
pub(super) struct Inventory {
    pub cases: Vec<Arc<Case>>,
    pub skipped: Vec<CaseResult>,
}

/// Which of a binary's listed cases a target runs and which it reports as skipped.
#[derive(Clone, Copy)]
pub(super) struct Choice<'f> {
    pub mode: RunIgnored,
    pub prefixes: &'f [String],
    pub configured_filter: Option<&'f str>,
    pub filter: Option<&'f Filter>,
    /// The cases the project's skip list leaves out.
    pub left_out: &'f [CaseId],
}

pub(super) fn discover(
    ctx: &RunCtx<'_>,
    binaries: &[Arc<Binary>],
    choice: Choice<'_>,
    (width, member): (u32, &Member),
    deadline: Instant,
) -> fastgate_diag::Result<Inventory> {
    let mut inventory = Inventory::default();
    let mut modules = prefixes::Modules::new(choice.prefixes);
    let mut listed = listed(ctx, binaries, (width, member), deadline).into_iter();
    for binary in binaries {
        let mut next = || judged(ctx, binary, listed.next().flatten());
        let all = next()?;
        let ignored = next()?;
        choose(
            ctx,
            binary,
            (all, ignored),
            choice,
            &mut modules,
            &mut inventory,
        )?;
    }
    if let Some(path) = modules.missing() {
        return Err(incomplete(
            ctx,
            format!("no eligible native Rust case matches `case-prefixes` entry `{path}`"),
        ));
    }
    Ok(inventory)
}

/// Lists one binary's cases on the caller's thread and adds those the target selects, with the
/// same judgement as [`discover`]. The listing's stderr is not logged, because the target's final
/// inventory lists the binary again and logs it then.
pub(super) fn discover_one(
    ctx: &RunCtx<'_>,
    binary: &Arc<Binary>,
    (choice, deadline): (Choice<'_>, Instant),
    ended: &mut Ended,
) -> fastgate_diag::Result<Inventory> {
    let never = || false;
    let all = list(ctx, binary, (false, deadline), &never, ended)?;
    let ignored = list(ctx, binary, (true, deadline), &never, ended)?;
    let (all, ignored) = (all.names, ignored.names);
    let (all, ignored) = (
        all.map_err(|why| incomplete(ctx, why))?,
        ignored.map_err(|why| incomplete(ctx, why))?,
    );
    let mut inventory = Inventory::default();
    debug_assert!(choice.prefixes.is_empty());
    choose(
        ctx,
        binary,
        (all, ignored),
        choice,
        &mut prefixes::Modules::new(&[]),
        &mut inventory,
    )?;
    Ok(inventory)
}

impl Choice<'_> {
    fn selects(self, modules: &mut prefixes::Modules<'_>, name: &str, ignored: bool) -> bool {
        self.configured_filter
            .is_none_or(|filter| name.contains(filter))
            && modules.select(name, ignored, self.mode)
    }
}

fn choose(
    ctx: &RunCtx<'_>,
    binary: &Arc<Binary>,
    (all, ignored): (BTreeSet<String>, BTreeSet<String>),
    choice: Choice<'_>,
    modules: &mut prefixes::Modules<'_>,
    inventory: &mut Inventory,
) -> fastgate_diag::Result<()> {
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
        let ignored = ignored.contains(&name);
        if !choice.selects(modules, &name, ignored) {
            continue;
        }
        let id = CaseId(format!("{} {name}", binary.id));
        let skip = match (ignored, &choice.mode) {
            (false, RunIgnored::Only) => continue,
            (true, RunIgnored::Default) => true,
            _ => choice.left_out.contains(&id),
        };
        match skip {
            true => {
                if choice.filter.is_none_or(|filter| filter.matches(&id)) {
                    inventory
                        .skipped
                        .push(CaseResult::new(id, Reported::Skipped, None));
                }
            }
            false => inventory.cases.push(Arc::new(Case {
                id,
                binary: Arc::clone(binary),
                name,
                ignored,
            })),
        }
    }
    Ok(())
}

/// One listing call as it ended: its stderr, kept for the log, and its names or why it has none.
struct Listed {
    stderr: Vec<u8>,
    names: Result<BTreeSet<String>, String>,
}

/// Lists every binary twice, all cases and then the ignored ones, with up to `width` calls at
/// once, each on the slot of one case of `member`. The result keeps that order: two slots per binary. A call that failed stops every later
/// call: one not yet started never starts, so its slot stays empty, and one already running is
/// stopped and gives an error. Only slots after a failure can be empty or stopped, and judging
/// ends at that failure, so neither is ever read.
fn listed(
    ctx: &RunCtx<'_>,
    binaries: &[Arc<Binary>],
    (width, member): (u32, &Member),
    deadline: Instant,
) -> Vec<Option<fastgate_diag::Result<Listed>>> {
    let calls: Vec<_> = binaries
        .iter()
        .flat_map(|binary| [(binary, false), (binary, true)])
        .collect();
    let mut slots = parallel::in_order(calls.len(), width as usize, |index, stop| {
        let (binary, ignored) = calls[index];
        let result = match member.asker().wait(crate::jobs::CASE_BYTES, stop) {
            Ok(Some(launch)) => {
                // Only a listing that runs is on the target's own time, not one that waits.
                let _runs = super::clock::running();
                let mut ended = Ended::NotStarted;
                let result = list(ctx, binary, (ignored, deadline), stop, &mut ended);
                match launch.end(ended) {
                    Ok(()) => result,
                    Err(why) => Err(incomplete(ctx, why)),
                }
            }
            Ok(None) => Err(remaining(ctx, deadline)
                .err()
                .unwrap_or_else(|| incomplete(ctx, "a listing was stopped before it started"))),
            Err(why) => Err(incomplete(ctx, why)),
        };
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

/// One listing of `binary`, the ignored cases when asked. `ended` learns what became of its
/// process once it started.
fn list(
    ctx: &RunCtx<'_>,
    binary: &Binary,
    (ignored, deadline): (bool, Instant),
    stop: &dyn Fn() -> bool,
    ended: &mut Ended,
) -> fastgate_diag::Result<Listed> {
    fastgate_base::trace::record_list_call();
    let _list = fastgate_base::trace::agg_target_span("test_list", ctx.target);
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
    // Listing runs the tests' own code, so it reaches no database when the target has one.
    let none = (ctx.run.database.is_some() || !ctx.run.resources.is_empty())
        .then(|| Copy::none(&launcher.launch_env()));
    let output = launcher.native_case(NativeCase {
        cwd: &binary.cwd,
        folder: &folder,
        argv: &args,
        extra_env: &binary.env,
        copy: none.as_ref(),
        cap: remaining(ctx, deadline)?,
        bytes: MAX_OUTPUT,
        stop: Some(stop),
        pooled: false,
    });
    ended.add(Ended::of(&output));
    let output = output.finished?;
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
            "benchmark" | "bench" => {}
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

impl Case {
    /// A listed, not ignored case of `binary`, for tests of what runs it.
    #[cfg(test)]
    pub(super) fn listed(binary: &Arc<Binary>, name: &str) -> Arc<Self> {
        Arc::new(Self {
            id: CaseId(format!("{} {name}", binary.id)),
            binary: Arc::clone(binary),
            name: name.to_owned(),
            ignored: false,
        })
    }

    /// Runs the case, on a copy of its own when the target has a database `session`. A copy that
    /// could not be made or dropped is a fault of the target, whatever the case said. One whose
    /// case could not be seen to end is left to the session's end. A failed case is noted on the
    /// target's database with its copy and its time. It also says what became of its process.
    pub(super) fn run(
        &self,
        ctx: &RunCtx<'_>,
        deadline: Instant,
        (case_wrap, database): (&[String], Option<(&dyn Session, &TargetDatabase<'_>)>),
    ) -> (Completed, Ended) {
        let session = database.map(|(session, _)| session);
        let mut ended = Ended::NotStarted;
        let mut run = || {
            let copy = session.map(|session| session.copy(&self.name));
            let copy = copy.transpose()?;
            let from = std::time::SystemTime::now();
            let row = self.execute(ctx, deadline, (case_wrap, copy.as_ref()), &mut ended)?;
            let failed = matches!(row.reported, Reported::Failed | Reported::TimedOut);
            if let (Some((_, target)), Some(copy), true) = (database, &copy, failed) {
                target.failed(Launched {
                    copy: copy.name.clone(),
                    case: self.id.0.clone(),
                    from,
                    to: std::time::SystemTime::now(),
                });
            }
            if row.reported != Reported::Passed {
                ctx.launcher.note(&row.log_block());
            }
            let mut done = Completed {
                row: Some(row),
                faults: Vec::new(),
            };
            if let (Some(session), Some(copy)) = (session, copy) {
                done.faults
                    .extend(session.drop(&copy).err().map(|why| *why));
            }
            Ok(done)
        };
        let done = run().unwrap_or_else(|why: Box<Diagnostic>| Completed::fault(*why));
        (done, ended)
    }

    fn execute(
        &self,
        ctx: &RunCtx<'_>,
        deadline: Instant,
        (case_wrap, copy): (&[String], Option<&Copy>),
        ended: &mut Ended,
    ) -> fastgate_diag::Result<CaseResult> {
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
        let output = ctx.run_native(
            &self.name,
            super::clock::real(deadline),
            NativeCase {
                cwd: &self.binary.cwd,
                folder: &folder,
                argv: &args,
                extra_env: &environment,
                copy,
                cap,
                bytes: CASE_CAPTURE,
                stop: None,
                pooled: true,
            },
        );
        ended.add(Ended::of(&output));
        let output = output.finished?;
        let forced = output.leaked || output.survivors;
        let captures = Captured {
            end: fastgate_run::process::Ended {
                exit: output.exit,
                signal: output.signal,
                killed: output.timed_out,
                wall: output.wall,
            },
            stdout: output.stdout,
            stderr: output.stderr,
        };
        let row = {
            let _judge = fastgate_base::trace::agg_target_span("judging", ctx.target);
            self.parse(ctx, &folder, captures, forced)
        };
        let mut row = row?;
        row.cpu = output.cpu;
        row.peak_bytes = output.peak_bytes;
        folder
            .remove(OUTCOME_FILE)
            .map_err(|why| incomplete(ctx, why))?;
        Ok(row)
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
        let record = match output.end.killed {
            true => None,
            false => folder
                .read_bounded(OUTCOME_FILE, OUTCOME_LIMIT)
                .map_err(|why| incomplete(ctx, why))?,
        };
        let record = record.unwrap_or_default();
        let report = mimic::report(&record);
        // A harness that reports to its log file leaves the text of a failure only there.
        let stdout = match report {
            Some(Ok(report)) => stdout + report,
            _ => stdout,
        };
        let died = match output.end.killed {
            true => None,
            false => died::itself(&self.name, &stdout, &record, &output.end),
        };
        let (reported, duration) = if output.end.killed {
            (Reported::TimedOut, Some(wall))
        } else if died.is_some() {
            (Reported::Failed, Some(wall))
        } else {
            let judged = match report {
                Some(report) => report
                    .and_then(|report| mimic::outcome(&self.name, report, output.end.exit))
                    .map(|(reported, summary)| (reported, Some(summary))),
                None => witness(&self.name, &record, output.end.exit)
                    .map(|reported| (reported, case_summary(&stdout, reported))),
            };
            let (reported, summary) = judged.map_err(|why| {
                let details = retained(&stdout, stderr).0;
                let by = died::by(&output.end);
                incomplete(ctx, format!("test {}: {why}{by}\n{details}", self.id))
            })?;
            let budget = match reported {
                Reported::Passed if !forced_retirement => ctx.run.budget,
                _ => None,
            };
            let duration = summary.and_then(|summary| measured(&summary, wall, budget));
            (reported, duration)
        };
        let mut row = CaseResult::new(self.id.clone(), reported, duration);
        row.message = died;
        row.retries = Some(0);
        // The case's own process ran no longer than this, whatever its report says of its time.
        row.at_most = (reported == Reported::Passed).then_some(wall);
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

#[cfg(test)]
mod tests;
