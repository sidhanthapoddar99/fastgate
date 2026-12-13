//! The look at a run's stored passes before it asks the queue for anything.
//!
//! The wait for cores, memory and a build lane is the cost of a run that has its answers already.
//! So the starter settles what it can first, for good, and asks only for what is left. A target it
//! could not settle is decided again by the worker that holds the grant, because another checkout
//! may have stored its pass during the wait.

use super::{Ctx, Failure, Home, Outcome, Queue, Request, Work, fault, keep_timings};
use crate::commands::run::{max_output, reuse, run_dir, timing_row, worst};
use crate::frame::events::seen::{Ended, Seen};
use crate::runview::Picked;
use crate::runview::output::{self, Shown};
use crate::runview::record::Pending;
use fastgate_base::env::{LEASE_ENV_NAMES, MEMORY_ENV, SLOTS_ENV};
use fastgate_base::fs::claimed::Claimed as Folder;
use fastgate_cache::ordinary::Results;
use fastgate_diag::{Diagnostic, Severity};
use fastgate_queue::launch::OWN_TMPDIR;
use fastgate_run::session::{self, Report, TargetReport};
use fastgate_run::verdict_cache::{Answered, Notes};
use fastgate_store::Area;
use std::collections::BTreeMap;

/// The most bytes of settled passes that travel in a worker's arguments, which every platform
/// limits. The worker looks up each target past it itself.
const CARRIED: usize = 20 << 10;

impl Work<'_> {
    /// What the run's stored passes answer now, for a run that would ask the queue for `request`.
    /// Nothing for a run that keeps only some cases, reuses nothing or runs in another run's grant.
    pub(in crate::commands::run) fn look(
        &self,
        home: &Home,
        queue: &Queue,
        request: &Request,
    ) -> Answered {
        let whole = self.filter.is_none() && self.write_cap.is_none();
        let nested = queue.child_memory_budget().is_some();
        let may = whole && !nested && Results::holds_a_pass(home, self.project);
        let Some((mode, args)) = self.reuse.filter(|_| may) else {
            return Answered::default();
        };
        // No decision reads or writes the run's own folder, which its worker claims later.
        let logs = home.project_dir(Area::Logs, self.project);
        let dir = logs
            .ok()
            .and_then(|(dir, _)| Folder::open_private(&dir).ok());
        let grant = likely_grant(queue, request);
        let (false, Some(dir), Some(grant)) = (reuse::shadow(args), dir, grant) else {
            return Answered::default();
        };
        let _span = fastgate_base::trace::span("coordinator_reuse");
        self.deciding(home, &dir, (mode, args), |verdicts, planned, languages| {
            let Some(verdicts) = verdicts else {
                return Answered::default();
            };
            let names = self.picked.targets.iter();
            let mut asked = self.asked(names, &grant, (planned, languages), &verdicts);
            for (_, env) in asked.iter_mut().filter(|_| OWN_TMPDIR) {
                // The lease gives the run a folder of its own, which no key holds.
                env.remove("TMPDIR");
            }
            if asked.is_empty() {
                return Answered::default();
            }
            let mut answered = verdicts.answer(&asked);
            if !answered.left(&self.picked.targets).is_empty() {
                answered.keep_within(CARRIED);
            }
            answered
        })
    }

    /// The outcome of a run with ID `run` whose `report` holds reused targets alone, and its
    /// history row unless the home's case keys could not be read.
    pub(super) fn reused_outcome(
        &self,
        home: &Home,
        (dir, run): (&Folder, &str),
        report: &Report,
        notes: &Notes,
    ) -> (Outcome, Option<Pending>) {
        let set_overrides = self.loaded.options.set_args();
        let shown = Shown {
            verdict_notes: notes,
            shadow: &BTreeMap::new(),
            explain_cache: self.explain_cache,
            runs: &self.loaded.config.runs,
            setting_sources: &self.loaded.setting_sources,
            set_overrides: &set_overrides,
            picked: self.picked,
            report,
            run_id: run,
            run_dir: dir.path(),
            max_output: self.reuse.map_or(0, |(_, args)| max_output(args)),
            rerun: self.rerun,
        };
        // What a worker warns of before its target runs.
        let mut diagnostics = self.loaded.warnings.clone();
        diagnostics.extend(home.warnings().iter().cloned());
        let keys = home.case_keys().map_err(|d| Diagnostic {
            severity: Severity::Warning,
            ..*d
        });
        diagnostics.extend(keys.as_ref().err().cloned());
        let outcome = output::outcome(&shown)
            .field("root", &self.loaded.root)
            .diagnostics(diagnostics)
            .exit(worst(report));
        let row = || timing_row(run, (self.commit, self.started), report, self.picked);
        (outcome, keys.is_ok().then(row))
    }
}

/// The variables an idle machine's lease would give the run. A command's key still holds its grant,
/// so before the wait only a pass made on an idle machine matches one. `None` when the queue cannot
/// say what that grant is.
fn likely_grant(queue: &Queue, request: &Request) -> Option<Vec<(String, String)>> {
    let (threads, _) = queue.stable_capacity(request).ok()?;
    let threads = threads.min(request.ask.threads_max);
    let value = |name: &str| match name {
        MEMORY_ENV => request.ask.memory.to_string(),
        _ => threads.to_string(),
    };
    let names = LEASE_ENV_NAMES
        .into_iter()
        .filter(|name| *name != SLOTS_ENV);
    Some(names.map(|name| (name.to_owned(), value(name))).collect())
}

/// Ends a run that its stored passes answer whole: it has no lease, starts nothing and reports each
/// target as a worker that reused the pass would have.
pub(in crate::commands::run) fn finished(
    ctx: &Ctx<'_>,
    home: &Home,
    work: &Work<'_>,
    answered: &Answered,
    warnings: Vec<Diagnostic>,
) -> Result<Outcome, Failure> {
    let dir = run_dir(home, work.project, work.run_id)?;
    let (mut report, mut notes) = (reused_run(Vec::new()), Notes::new());
    merge(answered, work.selection, &dir, (&mut report, &mut notes))?;
    let (outcome, row) = work.reused_outcome(home, (&dir, work.run_id), &report, &notes);
    tell(ctx, work, answered);
    let mut outcome = outcome.diagnostics(warnings);
    if super::graph(work).is_some() {
        outcome = outcome.no_next();
    }
    keep_timings(ctx, home, work, &outcome, row.into_iter().collect());
    Ok(outcome)
}

/// `picked` with only the targets that `answered` leaves to run.
pub(in crate::commands::run) fn left(picked: &Picked, answered: &Answered) -> Picked {
    Picked {
        targets: answered.left(&picked.targets),
        ..picked.clone()
    }
}

/// Shows each settled target as ended in the run's live view.
pub(super) fn tell(ctx: &Ctx<'_>, work: &Work<'_>, answered: &Answered) {
    let Some(live) = ctx.live else {
        return;
    };
    for target in answered.passes.keys().cloned() {
        let status = Ended::Passed;
        live.observe(Some(work.run_id), Seen::End { target, status });
    }
}

/// Adds the settled targets and their notes to `report`, in the order of `selection`.
pub(in crate::commands::run) fn merge(
    answered: &Answered,
    selection: &[String],
    dir: &Folder,
    (report, notes): (&mut Report, &mut Notes),
) -> Result<(), Failure> {
    if answered.passes.is_empty() {
        return Ok(());
    }
    for name in answered.passes.keys() {
        let (target, note) = settled(answered, name, dir)?;
        report.targets.push(target);
        notes.extend(note);
    }
    let place = |target: &TargetReport| selection.iter().position(|name| *name == target.name);
    report.targets.sort_by_key(place);
    Ok(())
}

/// The report of the settled target `name`, whose log goes to `dir`, and its note.
pub(super) fn settled(
    answered: &Answered,
    name: &str,
    dir: &Folder,
) -> Result<(TargetReport, Notes), Failure> {
    let answer = &answered.passes[name];
    let report = session::reused_report(dir, name, answer.pass.clone(), answer.skipped)
        .ok_or_else(|| {
            fault(format!(
                "the log of the reused target `{name}` was not written"
            ))
        })?;
    Ok((report, Notes::from([(name.into(), answer.note.clone())])))
}

/// The report of a run whose `targets` all reused verified passes: no worker ran them, so it used
/// no width, saw no load and its unit named no limits.
pub(super) fn reused_run(targets: Vec<TargetReport>) -> Report {
    Report {
        no_work: None,
        targets,
        filter: None,
        steps: Vec::new(),
        width: 0,
        queue: "machine".into(),
        seen: Default::default(),
        diagnostics: Vec::new(),
        stopped: None,
    }
}
