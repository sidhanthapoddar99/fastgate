//! Runs a target's pytest suite: in one process, or in groups of files over the run's cores. A file
//! that fails in a group and may only miss the files before it is looked at again, in the
//! project's own order, before it counts as red.

mod early;
mod order;
mod plan;
mod report;
mod search;

use crate::Folder;
use crate::env::Search;
use crate::process::{Bench, Job, Outcome, Ran, variable};
use crate::records::Records;
use early::{Early, Found};
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_run::contract::{Capabilities, Executed, Filter, Grain, ResultSink, RunCtx, Runner};
use fastgate_run::language::ToolQuery;
use fastgate_run::session::Phase;
use fastgate_run::width::test_width;
use fastgate_run::{CaseId, CaseResult};
use fastgate_workspace::config::Suite;

/// How often processes that died are followed by others for the files they left.
const DEATHS: usize = 10;

pub(crate) struct PytestRunner<'a> {
    pub suite: &'a Suite,
    /// Whether the test files may run in groups.
    pub split: bool,
    pub records: Folder<'a>,
}

/// What the whole target came to so far.
struct Tally<'s> {
    sink: &'s mut dyn ResultSink,
    rows: Vec<CaseResult>,
    faults: Vec<Diagnostic>,
    warnings: Vec<Diagnostic>,
    version: Option<String>,
    killed: bool,
    /// The cases that the project's skip list leaves out.
    left_out: &'s [CaseId],
}

/// One process that ended, with the job it had.
type Done = (Job, Ran);

impl Tally<'_> {
    /// Every process names the cases it leaves out, also one that runs files again.
    fn row(&mut self, row: CaseResult) {
        if self.left_out.contains(&row.id) && self.rows.iter().any(|known| known.id == row.id) {
            return;
        }
        self.sink.case(row.clone());
        self.rows.push(row);
    }

    fn fault(&mut self, target: &str, why: &str) {
        let text = format!("target `{target}`: {why}");
        self.faults
            .push(Diagnostic::error(&code::REPORT_DISAGREES, text));
    }
}

impl Runner for PytestRunner<'_> {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            grain: Grain::Case,
            filter: true,
        }
    }

    fn execute(
        &self,
        ctx: &RunCtx<'_>,
        filter: Option<&Filter>,
        _phase: &mut Phase,
        sink: &mut dyn ResultSink,
    ) -> Executed {
        let mut tally = Tally {
            sink,
            rows: Vec::new(),
            faults: Vec::new(),
            warnings: Vec::new(),
            version: None,
            killed: false,
            left_out: ctx.left_out,
        };
        match self.run(ctx, filter, &mut tally) {
            Err(fault) if tally.rows.is_empty() => return Executed::stopped(*fault),
            // Cases that ended before the fault keep their results beside it.
            Err(fault) => tally.faults.push(*fault),
            Ok(()) => {}
        }
        report::executed(ctx.target, filter, tally)
    }
}

impl PytestRunner<'_> {
    fn run(
        &self,
        ctx: &RunCtx<'_>,
        filter: Option<&Filter>,
        tally: &mut Tally<'_>,
    ) -> fastgate_diag::Result<()> {
        let (var, ask) = (
            |name: &str| variable(ctx.launcher, name),
            |query: &ToolQuery| ask(ctx, query),
        );
        let search = Search::of(self.suite, ctx.run, ctx.root, &var, &ask);
        let python = search.find().map_err(|why| missing(ctx, &why))?;
        let install = search.installs_pytest(&python);
        let bench = Bench::new(ctx, self.suite, python)?;
        let mut records = Records::load(self.records, ctx.target);
        let mut jobs = match filter {
            Some(filter) => vec![plan::filtered(ctx.root, filter)],
            None => self.plan(ctx, &records),
        };
        let mut split = jobs.len() > 1;
        let early = split.then(|| Early::new(&records, jobs.len()));
        let (mut done, mut found) = processes(&bench, jobs, early, tally)?;
        // Only pytest reads all of a project's settings, so a group says when they need one process.
        if split && done.iter().any(|(_, ran)| ran.alone.is_some()) {
            (split, jobs) = (false, vec![Job::default()]);
            (done, found) = processes(&bench, jobs, None, tally)?;
        }
        if let Outcome::NoPytest(why) = done[0].1.outcome() {
            let program = bench.python.program.display();
            return Err(missing(ctx, &format!("{program} {why}. Run `{install}`")));
        }
        if split {
            let width = test_width(self.suite.threads, ctx.width);
            order::settle((&bench, width), &mut records, &done, found, tally)?;
        } else {
            let failed = done.iter().flat_map(|(_, ran)| &ran.failed);
            failed.for_each(|(_, row)| tally.row(row.clone()));
            records.alone = done[0].1.alone.clone();
        }
        let files: usize = done.iter().map(|(_, ran)| ran.files.len()).sum();
        ctx.launcher.note(&format!(
            "{files} test files in {} pytest processes",
            done.len()
        ));
        if filter.is_none() {
            self.keep(ctx, records, &done, tally.faults.is_empty());
        }
        Ok(())
    }

    /// Keeps what the run showed about each file. A file that gave no case is gone or renamed. A
    /// broken run teaches one thing only: that groups do not work here.
    fn keep(&self, ctx: &RunCtx<'_>, mut records: Records, done: &[Done], whole: bool) {
        if whole {
            records.groups = done.iter().map(|(_, ran)| ran.order.clone()).collect();
            records.start = done
                .iter()
                .map(|(_, ran)| ran.start())
                .fold(f64::MAX, f64::min);
            let mut old = std::mem::take(&mut records.files);
            for (_, ran) in done {
                for (name, ms) in &ran.files {
                    let mut record = old.remove(name).unwrap_or_default();
                    record.ms = *ms;
                    record.passed = ran.passes(name);
                    record.own &= !record.passed;
                    records.files.insert(name.clone(), record);
                }
            }
        }
        if (whole || records.clash.is_some())
            && let Err(why) = records.save(self.records, ctx.target)
        {
            ctx.launcher
                .note(&format!("the times of the test files were not kept: {why}"));
        }
    }
}

fn missing(ctx: &RunCtx<'_>, why: &str) -> Box<Diagnostic> {
    Diagnostic::error(
        &code::CANNOT_START,
        format!("target `{}`: {why}", ctx.target),
    )
    .next_from_cause()
    .boxed()
}

fn ask(ctx: &RunCtx<'_>, query: &ToolQuery) -> Result<String, String> {
    let mut said = String::new();
    let argv: Vec<_> = [&query.program]
        .into_iter()
        .chain(&query.args)
        .cloned()
        .collect();
    let ended = ctx.launcher.run(&argv, &[], ctx.target_cap(), &mut |line| {
        said.push_str(line);
        true
    });
    match ended.map_err(|fault| fault.cause)?.exit {
        Some(0) => Ok(said),
        _ => Err(format!("{} failed", query.program)),
    }
}

/// Runs the jobs side by side, and after a process that died another for the files it left. `early`
/// checks the project's own order beside the first of them.
fn processes(
    bench: &Bench<'_>,
    mut jobs: Vec<Job>,
    early: Option<Early<'_>>,
    tally: &mut Tally<'_>,
) -> fastgate_diag::Result<(Vec<Done>, Found)> {
    let (mut all, mut found) = (Vec::new(), Found::default());
    let beside = jobs.len() > 1;
    let mut first = None;
    if let Some(mut early) = early {
        let mut ran = bench.watch(&jobs, &mut |row| tally.row(row), &mut early)?;
        found = early.found(&mut ran);
        first = Some(ran);
    }
    for round in 0.. {
        let ran = match first.take() {
            Some(ran) => ran,
            None => bench.run(&jobs, beside, &mut |row| tally.row(row))?,
        };
        let mut next = Vec::new();
        for (job, ran) in jobs.into_iter().zip(ran) {
            next.extend(ended(bench, &job, &ran, round < DEATHS, tally));
            all.push((job, ran));
        }
        if next.is_empty() {
            break;
        }
        jobs = next;
    }
    Ok((all, found))
}

/// Judges how one process ended. Gives the job for the files it left when a case ended it.
fn ended(
    bench: &Bench<'_>,
    job: &Job,
    ran: &Ran,
    again: bool,
    tally: &mut Tally<'_>,
) -> Option<Job> {
    tally.version = ran.version.clone().or(tally.version.take());
    tally.killed |= ran.ended.killed;
    if job.worker.is_some() && ran.alone.is_some() {
        return None;
    }
    match ran.outcome() {
        Outcome::Whole | Outcome::NoPytest(_) => None,
        Outcome::Crashed(cases) => {
            cases.iter().for_each(|case| tally.row(ran.died(case)));
            if !again || ran.alone.is_some() {
                tally.fault(
                    bench.ctx.target,
                    "pytest died, and other test files did not run",
                );
                return None;
            }
            let left = cases.into_iter().map(|case| case.file);
            let over: Vec<_> = ran.files.keys().cloned().chain(left).collect();
            job.without(&over)
        }
        Outcome::Broken(why) => {
            tally.fault(bench.ctx.target, &why);
            None
        }
    }
}
