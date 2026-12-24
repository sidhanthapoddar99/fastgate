//! Runs a target's pytest suite: in one process, or in groups of files over the run's cores. A file
//! that fails in a group and may only miss the files before it is looked at again, in the
//! project's own order, before it counts as red.

mod early;
mod order;
mod over;
mod plan;
mod report;
mod search;
mod stop;

use crate::Folder;
use crate::env::Search;
use crate::process::{Bench, Job, Outcome, Ran};
use crate::records::Records;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_run::contract::{
    Capabilities, Executed, Filter, Grain, ResultSink, RunCtx, Runner, Schedule,
};
use fastgate_run::database::{Databases, Workers};
use fastgate_run::language::ToolQuery;
use fastgate_run::session::{Move, NativeStop, Phase};
use fastgate_run::width::test_width;
use fastgate_run::{CaseId, CaseResult, Reported};
use fastgate_workspace::config::{Suite, SuiteTool};
use std::collections::BTreeSet;
use std::path::Path;
use std::time::Instant;
use stop::{Proof, Stop, Watched, left};

/// How often processes that died are followed by others for the files they left.
const DEATHS: usize = 10;

pub(crate) struct PytestRunner<'a> {
    pub suite: &'a Suite,
    /// Whether the test files may run in groups.
    pub split: bool,
    pub records: Folder<'a>,
    pub databases: Option<&'a dyn Databases>,
    pub schedule: Schedule<'a>,
}

/// What the whole target came to so far.
struct Tally<'s> {
    sink: &'s mut dyn ResultSink,
    rows: Vec<CaseResult>,
    /// The failures that were told while their processes still ran.
    told: BTreeSet<CaseId>,
    faults: Vec<Diagnostic>,
    warnings: Vec<Diagnostic>,
    version: Option<String>,
    killed: bool,
    /// The cases that the project's skip list leaves out.
    left_out: &'s [CaseId],
    /// How the run ended before its last case, when it did.
    stop: Option<NativeStop>,
}

/// One process that ended, with the job it had.
type Done = (Job, Ran);

impl Tally<'_> {
    /// Takes a case while its process still runs. A failure comes here only once it is certain, and
    /// again with all others at the end.
    fn live(&mut self, row: CaseResult) {
        let failed = matches!(row.reported, Reported::Failed | Reported::TimedOut);
        let told = failed.then(|| row.id.clone());
        self.row(row);
        self.told.extend(told);
    }

    /// Every process names the cases it leaves out, also one that runs files again.
    fn row(&mut self, row: CaseResult) {
        if self.told.remove(&row.id) {
            return;
        }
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
            filter: !crate::has_worker_database(self.suite),
        }
    }

    fn execute(
        &self,
        ctx: &RunCtx<'_>,
        filter: Option<&Filter>,
        phase: &mut Phase,
        sink: &mut dyn ResultSink,
    ) -> Executed {
        let mut tally = Tally {
            sink,
            rows: Vec::new(),
            told: BTreeSet::new(),
            faults: Vec::new(),
            warnings: Vec::new(),
            version: None,
            killed: false,
            left_out: ctx.left_out,
            stop: None,
        };
        let workers = match self.workers(ctx, filter) {
            Ok(workers) => workers,
            Err(why) => return Executed::stopped(*why),
        };
        let result = self.run(ctx, filter, &mut tally, workers.as_ref());
        if let Some(workers) = workers {
            if fastgate_exec::process::owned::launches_blocked() {
                tally.fault(
                    ctx.target,
                    "database worker retirement could not be verified",
                );
            } else {
                tally.faults.extend(workers.session.close());
            }
        }
        match result {
            Err(fault) if tally.rows.is_empty() => return report::stopped(*fault, tally.faults),
            // Cases that ended before the fault keep their results beside it.
            Err(fault) => tally.faults.push(*fault),
            Ok(()) => {}
        }
        if let Some(mut stop) = tally.stop.take() {
            // Cases that a broken run lost cannot be told from those it left.
            stop.remaining = stop.remaining.filter(|_| tally.faults.is_empty());
            phase.advance(Move::Failure);
            phase.advance(Move::Drained);
            phase.advance(Move::Reconciled(stop));
        }
        report::executed(ctx.target, filter, tally)
    }

    /// A parameter can be made while pytest collects, and a run with a worker database takes no
    /// filter.
    fn recalls(&self, _: (&Path, &str), filter: &Filter, case: &CaseId, _: bool) -> Option<bool> {
        let takes = || filter.takes_always(case, '[');
        self.capabilities().filter.then(takes).flatten()
    }
}

impl PytestRunner<'_> {
    fn workers(
        &self,
        ctx: &RunCtx<'_>,
        filter: Option<&Filter>,
    ) -> fastgate_diag::Result<Option<Workers>> {
        let SuiteTool::Pytest {
            database: Some(db), ..
        } = &self.suite.tool
        else {
            return Ok(None);
        };
        if filter.is_some()
            || !ctx.left_out.is_empty()
            || matches!(self.schedule, Schedule::Around(_))
        {
            return Err(ctx
                .cannot_start("pytest-xdist requires the full test selection")
                .boxed());
        }
        let broker = self
            .databases
            .ok_or_else(|| ctx.cannot_start("this run serves no database").boxed())?;
        let width = test_width(self.suite.parallel, ctx.width);
        broker
            .workers(db, &ctx.run.env, width, Instant::now() + ctx.run.timeout)
            .map(Some)
    }

    fn run(
        &self,
        ctx: &RunCtx<'_>,
        filter: Option<&Filter>,
        tally: &mut Tally<'_>,
        workers: Option<&Workers>,
    ) -> fastgate_diag::Result<()> {
        let cwd = ctx.run.cwd.as_deref().unwrap_or(ctx.root);
        let (var, ask, hidden) = (
            |name: &str| ctx.launcher.variable(name),
            |query: &ToolQuery| ask(ctx, query),
            |name: &str| fastgate_run::language::hidden_program(ctx.root, cwd, &ctx.run.env, name),
        );
        let search = Search::of(self.suite, ctx.run, ctx.root, (&var, &ask, &hidden));
        let python = search.find().map_err(|why| missing(ctx, &why))?;
        let install = search.installs_pytest(&python);
        let bench = Bench::new(ctx, self.suite, python, workers)?;
        let mut records = Records::load(self.records, ctx.target);
        let mut jobs = match (self.schedule, filter) {
            (Schedule::Around(cases), _) => vec![plan::of_cases(ctx.root, cases)],
            (_, Some(filter)) => vec![plan::filtered(ctx.root, filter)],
            (_, None) => self.plan(ctx, &records),
        };
        let mut split = jobs.len() > 1;
        let (mut done, mut watched) = self.processes(&bench, &records, jobs, tally)?;
        // Only pytest reads all of a project's settings, so a group says when they need one process.
        if split && done.iter().any(|(_, ran)| ran.alone.is_some()) {
            (split, jobs) = (false, vec![Job::default()]);
            (done, watched) = self.processes(&bench, &records, jobs, tally)?;
        }
        if let Outcome::NoPytest(why) = done[0].1.outcome() {
            let program = bench.python.program.display();
            return Err(missing(ctx, &format!("{program} {why}. Run `{install}`")));
        }
        let proof = Proof {
            records: &records,
            root: ctx.root,
            split,
            beside: Some(&watched.found.beside),
        };
        let left = watched.stopped.as_ref().map(|_| left(proof, &done));
        // A run that was told to end and had ended already left nothing.
        let stopped = left.filter(|left| left.as_ref().is_none_or(|left| !left.is_empty()));
        if !split || stopped.is_some() {
            for (job, ran) in &done {
                let certain = ran
                    .failed
                    .iter()
                    .filter(|(file, _)| proof.holds(job, ran, file));
                certain.for_each(|(_, row)| tally.row(row.clone()));
            }
        }
        let whole = stopped.is_none();
        if !split {
            records.alone = done[0].1.alone.clone();
        } else if whole {
            let width = test_width(self.suite.parallel, ctx.width);
            order::settle((&bench, width), &mut records, &done, watched.found, tally)?;
        }
        tally.stop = stopped.map(|remaining| NativeStop {
            first: watched.stopped,
            remaining,
            went_on: true,
        });
        let files: usize = done.iter().map(|(_, ran)| ran.files.len()).sum();
        ctx.launcher.note(&format!(
            "{files} test files in {} pytest processes",
            done.len()
        ));
        if filter.is_none() && !matches!(self.schedule, Schedule::Around(_)) {
            self.keep(ctx, records, &done, whole && tally.faults.is_empty());
        }
        Ok(())
    }

    /// Runs the jobs side by side, and after a process that died another for the files it left. A
    /// run that ends at its first failure is told to when one is certain.
    fn processes(
        &self,
        bench: &Bench<'_>,
        records: &Records,
        mut jobs: Vec<Job>,
        tally: &mut Tally<'_>,
    ) -> fastgate_diag::Result<(Vec<Done>, Watched)> {
        let beside = jobs.len() > 1;
        let stops = matches!(self.schedule, Schedule::FailFast);
        // Times that are known give an even split, so no process has much left when another ends.
        let gives = beside && records.files.is_empty();
        for job in &mut jobs {
            (job.stops, job.gives) = (stops, gives);
        }
        let proof = Proof {
            records,
            root: bench.ctx.root,
            split: beside,
            beside: None,
        };
        let mut stop = Stop::new(&jobs, proof, stops);
        let mut ran = bench.watch(&jobs, beside, &mut |row| tally.live(row), &mut stop)?;
        let mut watched = stop.watched(&mut ran);
        jobs = std::mem::take(&mut watched.jobs);
        let mut all = Vec::new();
        for round in 0.. {
            let mut next = Vec::new();
            for (job, ran) in jobs.into_iter().zip(ran) {
                let left = match watched.stopped {
                    Some(_) => Left::Stays,
                    None if round < DEATHS && bench.ctx.run.resources.is_empty() => Left::Runs,
                    None => Left::Fault,
                };
                next.extend(ended(bench, &job, &ran, left, tally));
                all.push((job, ran));
            }
            if next.is_empty() {
                break;
            }
            jobs = next;
            ran = bench.run(&jobs, beside, &mut |row| tally.row(row))?;
        }
        if watched.stopped.is_none()
            && let Some(lost) = over::lost(&all)
        {
            tally.fault(bench.ctx.target, &lost);
        }
        Ok((all, watched))
    }

    /// Keeps what the run showed about each file. A file that gave no case is gone or renamed. A
    /// broken run teaches one thing only: that groups do not work here.
    fn keep(&self, ctx: &RunCtx<'_>, mut records: Records, done: &[Done], whole: bool) {
        if whole {
            records.groups = done.iter().map(|(_, ran)| ran.all_files()).collect();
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
        if (whole || records.clash.is_some() || records.alone.is_some())
            && let Err(why) = records.save(self.records, ctx.target)
        {
            ctx.launcher
                .note(&format!("the times of the test files were not kept: {why}"));
        }
    }
}

fn missing(ctx: &RunCtx<'_>, why: &str) -> Box<Diagnostic> {
    ctx.cannot_start(why).next_from_cause().boxed()
}

/// What the tool printed. A question that a plain child cannot answer is asked under the target's
/// guard, whose log keeps what the program said.
fn ask(ctx: &RunCtx<'_>, query: &ToolQuery) -> Result<String, String> {
    if let Some(printed) = ctx.ask_initial(query, Some(ctx.target_cap())) {
        return Ok(printed);
    }
    let argv: Vec<_> = [&query.program]
        .into_iter()
        .chain(&query.args)
        .cloned()
        .collect();
    let mut said = String::new();
    let ended = ctx.launcher.run_tool(&argv, ctx.target_cap(), &mut |line| {
        said.push_str(line);
        true
    });
    match ended.map_err(|fault| fault.cause)?.exit {
        Some(0) => Ok(said),
        _ => Err(format!("{} failed", query.program)),
    }
}

/// What becomes of the files that a dead process left.
enum Left {
    Runs,
    /// The run was told to end, so they count as not run.
    Stays,
    Fault,
}

/// Judges how one process ended. Gives the job for the files it left when a case ended it.
fn ended(
    bench: &Bench<'_>,
    job: &Job,
    ran: &Ran,
    left: Left,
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
            match left {
                Left::Runs if ran.alone.is_none() => {
                    let broken = cases.into_iter().map(|case| case.file);
                    let over: Vec<_> = ran.files.keys().cloned().chain(broken).collect();
                    return job.without(&over);
                }
                Left::Stays => {}
                _ => {
                    let why = "pytest died, and other test files did not run";
                    tally.fault(bench.ctx.target, why);
                }
            }
            None
        }
        Outcome::Broken(why) => {
            tally.fault(bench.ctx.target, &why);
            None
        }
    }
}
