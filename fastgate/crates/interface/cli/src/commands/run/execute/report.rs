//! Keep the run's folders and reservation until the report and worker evidence are complete.

use super::super::{
    Started, TargetResults, count_run_folder, leaf_evidence, machine, mask_scratch_warnings,
    merge_stale_shared, report_directory, reuse, run_warnings, stale_shared_warning, targets,
    with_timings, worst,
};
use super::{Plan, open::Ready};
use crate::commands::open_ends::failed;
use crate::frame::spec::{Failure, Outcome};
use crate::runview::{
    self,
    output::{self, Shown},
    progress::Progress,
};
use fastgate_base::fs::claimed::Claimed as Folder;
use fastgate_diag::Diagnostic;
use fastgate_exec::scratch::Scratch;
use fastgate_queue::run_table::Place;

impl Plan<'_> {
    pub(super) fn start(&self, ready: Ready<'_>) -> Result<Outcome, Failure> {
        let work = &self.work;
        let loaded = work.loaded;
        let (run_dir, coordinator_dir) =
            report_directory(self.home, work.project, &ready.id, self.role.job())?;
        let mut diags = self.warnings(ready.tracked.as_deref())?;
        let mut scratch_warnings = Vec::new();
        let results = match (ready.nothing, ready.machine.as_ref()) {
            (Some(why), _) => {
                Scratch::sweep_only(&mut scratch_warnings);
                (
                    runview::early(work.picked, why, &mut diags),
                    None,
                    Default::default(),
                )
            }
            (None, Some(machine)) => self.run_targets(
                &ready.id,
                machine,
                (&run_dir, coordinator_dir.as_ref().unwrap_or(&run_dir)),
                &mut scratch_warnings,
                &mut diags,
            )?,
            (None, None) => return Err(machine::unleased()),
        };
        count_run_folder(&run_dir, self.role.job());
        if !scratch_warnings.is_empty() {
            mask_scratch_warnings(&mut scratch_warnings, loaded, work.filter);
        }
        diags.extend(scratch_warnings);
        let outcome = self.answer(
            &ready.id,
            &run_dir,
            ready.machine.as_ref().map(machine::Reserved::lease),
            results,
            diags,
        );
        let cache = ready
            .machine
            .as_ref()
            .and_then(machine::Reserved::claimed_builds);
        let folder = ready.machine.as_ref().map(machine::Reserved::build_folder);
        Ok(machine::builds::account(outcome, cache, folder))
    }

    fn warnings(&self, tracked: Option<&[String]>) -> Result<Vec<Diagnostic>, Failure> {
        let work = &self.work;
        let mut diags = work.loaded.warnings.clone();
        diags.extend(work.picked.warnings.iter().cloned());
        diags.extend(run_warnings(
            self.ctx,
            work.checkout,
            work.loaded,
            work.picked,
            tracked,
        )?);
        diags.extend(self.home.warnings().iter().cloned());
        Ok(diags)
    }

    fn run_targets(
        &self,
        run_id: &str,
        machine: &machine::Reserved,
        (run_dir, invocation_folder): (&Folder, &Folder),
        scratch_warnings: &mut Vec<Diagnostic>,
        diags: &mut Vec<Diagnostic>,
    ) -> Result<TargetResults, Failure> {
        let work = &self.work;
        let scratch = Scratch::start(self.home.root(), run_id, scratch_warnings)?;
        machine.register_scratch(scratch.path())?;
        let (job, leaf) = self.role.assigned().unzip();
        let run = Started {
            retryable: self
                .role
                .plan()
                .is_some_and(|p| p.retryable() && !p.of_gate()),
            work: machine::Work {
                run_id,
                ..self.work
            },
            home: self.home,
            run_dir,
            invocation_folder,
            scratch: &scratch,
            machine,
            job,
            leaf,
            args: self.args,
            // A read audit has every tool run its tests, so none answers from its own cache.
            fresh: crate::selection::reuses_nothing(self.args, &work.loaded.config)
                || reuse::audit(self.args).is_some(),
        };
        // What runs before the first target starts is a step that it waits for.
        let first = match self.role.job() {
            Some(job) => (job.target.clone(), job.part.clone()),
            None => (work.selection.first().cloned().unwrap_or_default(), None),
        };
        let mut progress = Progress::new(self.ctx, run_id, work.rerun, first);
        if self
            .role
            .plan()
            .is_some_and(|plan| plan.of_gate() || plan.retryable())
        {
            let (place, lease) = ((self.home, work.project), machine.lease().run());
            let clear = || machine::cap_clear(machine.lease()).is_ok();
            progress.notes(failed::Notes::of(place, (lease.as_str(), run_id), clear));
        }
        machine.tells(progress.teller());
        let place = Place {
            run: invocation_folder,
            memory: scratch.memory(),
        };
        // The coordinator of a target's worker looks for the whole run.
        let (mut report, mut timing, verdicts) = machine.growing(
            (&run.work, self.role.plan()),
            place,
            job.is_none(),
            |most| targets(&run, most, self.guard, &mut progress, diags),
        )?;
        if report.width > 0 {
            let peak = report.width.max(machine.peak_width());
            report.width = peak;
            if let Some(row) = &mut timing {
                row.timing.width = row.timing.width.max(peak);
            }
        }
        Ok((report, timing, verdicts))
    }

    fn append_results(
        &self,
        diags: &mut Vec<Diagnostic>,
        report: &fastgate_run::session::Report,
        verdicts: &fastgate_run::verdict_cache::Finished,
    ) {
        diags.extend(report.diagnostics.iter().cloned());
        diags.extend(
            report
                .targets
                .iter()
                .flat_map(|t| t.diagnostics.iter().cloned()),
        );
        if self.role.job().is_none() && !verdicts.stale_shared_build.is_empty() {
            diags.push(stale_shared_warning(&verdicts.stale_shared_build));
        }
    }

    fn answer(
        &self,
        run_id: &str,
        run_dir: &Folder,
        lease: Option<&fastgate_queue::Lease>,
        (report, timing, verdicts): TargetResults,
        mut diags: Vec<Diagnostic>,
    ) -> Outcome {
        let work = &self.work;
        let loaded = work.loaded;
        self.append_results(&mut diags, &report, &verdicts);
        let set_overrides = loaded.options.set_args();
        let shown = Shown {
            verdict_notes: &verdicts.notes,
            explain_cache: work.explain_cache,
            runs: &loaded.config.runs,
            model: &loaded.config.model,
            setting_sources: loaded.setting_sources(),
            lease,
            reserve: &loaded.reserve.effective,
            set_overrides: &set_overrides,
            picked: work.picked,
            root: &loaded.root,
            report: &report,
            run_id,
            run_dir: run_dir.path(),
            max_output: self.max_output,
            rerun: work.rerun,
        };
        let outcome = output::outcome(&shown)
            .field("root", &loaded.root)
            .diagnostics(diags)
            .exit(worst(&report));
        let stale_shared = merge_stale_shared(&verdicts.stale_shared_build);
        let outcome = match self.role.job() {
            Some(job) => {
                let found = (verdicts.deferred, stale_shared);
                leaf_evidence(outcome, job.part.as_deref(), &report, found)
            }
            None => outcome,
        };
        with_timings(self.ctx, self.home, work.project, loaded, outcome, timing)
    }
}
