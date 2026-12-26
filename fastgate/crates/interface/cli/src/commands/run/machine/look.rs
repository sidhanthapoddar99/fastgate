//! The look at a run's stored passes before it asks the queue for anything.
//!
//! The wait for cores, memory and a build lane is the cost of a run that has its answers already.
//! So the starter settles what it can first, for good, and asks only for what is left. A target it
//! could not settle is decided again by the worker that holds the grant, because another checkout
//! may have stored its pass during the wait.

use super::{Ctx, Failure, Home, Outcome, Queue, Work, fault, keep_timings};
use crate::commands::run::{Stands, max_output, reuse, run_dir, timing_row, worst};
use crate::frame::events::seen::Seen;
use crate::runview::Picked;
use crate::runview::output::{self, Shown};
use crate::runview::record::Pending;
use fastgate_base::fs::claimed::Claimed as Folder;
use fastgate_cache::ordinary::Results;
use fastgate_diag::{Diagnostic, Severity};
use fastgate_run::session::{self, Report, TargetReport};
use fastgate_run::verdict_cache::{Answered, Notes};
use fastgate_store::Area;
use std::collections::BTreeMap;

/// The most bytes of settled passes that travel in a worker's arguments, which every platform
/// limits. The worker looks up each target past it itself.
const CARRIED: usize = 20 << 10;

impl Work<'_> {
    /// What the run's stored passes answer now. Nothing for a run that reuses nothing or runs in
    /// another run's grant.
    pub(in crate::commands::run) fn look(
        &self,
        home: &Home,
        queue: &Queue,
        inspected: impl FnOnce(&fastgate_cache::files::Files),
    ) -> Answered {
        let nested = queue.child_memory_budget().is_some();
        let may = self.write_cap.is_none() && !nested;
        let may = may && Results::holds_a_pass(home, self.project);
        let Some(args) = self.reuse.filter(|_| may) else {
            return Answered::default();
        };
        let (false, Some(dir)) = (reuse::looks_only(args), self.looking_from(home)) else {
            return Answered::default();
        };
        let _span = fastgate_base::trace::span("coordinator_reuse");
        let placement = super::builds::disk_only(home, self);
        self.deciding_placed(
            home,
            &dir,
            args,
            None,
            placement,
            |verdicts, planned, languages| {
                let Some(mut verdicts) = verdicts else {
                    return Answered::default();
                };
                if let Some(earlier) = self.answered {
                    verdicts.waited_before(&earlier.waited);
                    // A look that no draw went before draws its own.
                    if !earlier.sampled.is_empty() {
                        verdicts.sample(&earlier.sampled);
                    }
                }
                let leaves = self.picked.targets.iter().map(String::as_str);
                // There is no lease yet, and no key holds what one grants.
                let lease = (&[][..], Stands::Outside);
                let mut asked = self.asked(leaves, lease, (planned, languages), &verdicts);
                asked.retain(|(name, _)| !verdicts.only_keeps(name));
                // A partial answer cannot hand off stepped targets. When a
                // part or a mandatory fresh run already guarantees a partial
                // answer, let the coordinator decide those consumers together.
                if asked.len() < self.picked.targets.len() {
                    asked.retain(|(name, _)| !planned.has_prerequisites(name));
                }
                if asked.is_empty() {
                    return Answered::default();
                }
                verdicts.answer(&asked, inspected)
            },
        )
    }

    /// The worker rechecks all the supervisor's command passes on one fresh inventory.
    pub(in crate::commands::run) fn confirm_commands(
        &self,
        home: &Home,
        queue: &Queue,
        earlier: &Answered,
    ) -> bool {
        let Some(args) = self.reuse else { return false };
        if queue.child_memory_budget().is_some() || self.write_cap.is_some() {
            return false;
        }
        let Some(dir) = self.looking_from(home) else {
            return false;
        };
        let placement = super::builds::disk_only(home, self);
        self.deciding_placed(
            home,
            &dir,
            args,
            None,
            placement,
            |run, planned, languages| {
                let Some(run) = run else { return false };
                let leaves = self.picked.targets.iter().map(String::as_str);
                let lease = (&[][..], Stands::Outside);
                let asked = self.asked(leaves, lease, (planned, languages), &run);
                run.confirm_commands(&asked, earlier, true)
            },
        )
    }

    /// Leaves in `answered` what the worker of the other targets is told. It decides the rest again.
    pub(in crate::commands::run) fn carries(&self, answered: &mut Answered) {
        if !answered.left(&self.picked.targets).is_empty() {
            // Only all the targets together tell whether a text of a filter took no case, so one
            // process judges them.
            let most = if self.filter.is_some() { 0 } else { CARRIED };
            answered.keep_within(most);
        }
    }

    /// The folder that a look names as the run's own, which its worker claims later. No decision
    /// reads or writes it.
    pub(super) fn looking_from(&self, home: &Home) -> Option<Folder> {
        let (dir, _) = home.project_dir(Area::Logs, self.project).ok()?;
        Folder::open_private(&dir).ok()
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
            setting_sources: self.loaded.setting_sources(),
            lease: None,
            reserve: &self.loaded.reserve.effective,
            set_overrides: &set_overrides,
            picked: self.picked,
            root: &self.loaded.root,
            report,
            run_id: run,
            run_dir: dir.path(),
            max_output: self.reuse.map_or(0, max_output),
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
        diagnostics.extend(report.diagnostics.iter().cloned());
        let outcome = output::outcome(&shown)
            .field("root", &self.loaded.root)
            .diagnostics(diagnostics)
            .exit(worst(report));
        let row = || timing_row(run, (self.commit, self.started), report, self.picked);
        (outcome, keys.is_ok().then(row))
    }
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
    if let Some(filter) = work.filter {
        let show = session::run_redactor(&work.loaded.config, Some(filter));
        report.filter = Some(session::kept_filter(&work.loaded.config, filter));
        let missed = report.missed_texts(filter, |text| show.apply(text));
        report.diagnostics.extend(missed);
    }
    work.keep_ends(home, &super::ends::of(&report));
    let (outcome, row) = work.reused_outcome(home, (&dir, work.run_id), &report, &notes);
    tell(ctx, work, answered);
    let mut outcome = outcome
        .diagnostics(warnings)
        .diagnostics(answered.warnings.clone());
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
    for name in answered.passes.keys() {
        live.observe(Some(work.run_id), Seen::reused(name));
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
                "the log of the reused check `{name}` was not written"
            ))
        })?;
    Ok((report, Notes::from([(name.into(), answer.noted())])))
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
