//! A shared recipe runs once, after reuse, beside the leaves that need no step: only the leaves
//! that need it wait for it. Its private staging folder lives as long as the coordinator's capture
//! session.

use super::super::super::{ShareOf, gate_memory, width_env, worker_unit};
use super::{Batch, Driver, Failure, fault};
use fastgate_base::fs::claimed::Claimed as Folder;
use fastgate_exec::process::owned;
use fastgate_run::session::{Preparation, Prepared, graph::State};
use fastgate_workspace::config::{Config, JobId};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

/// The shared steps of a run, ready to start.
pub(super) struct Steps<'a> {
    recipe: &'a [String],
    staging: PathBuf,
    /// Whether the steps must run with nothing beside them, because their processes cannot be
    /// ended or shown ended apart from the run's other processes.
    pub(super) alone: bool,
}

/// What the shared steps left: the result the leaves that need them read, and each step's report.
pub(super) type Done = Result<(Prepared, Vec<Value>), Failure>;

/// Whether the leaf `id` may not start while the shared steps of `batch` run: it needs one of
/// them, or the steps must run alone.
pub(super) fn waits_for_steps(config: &Config, batch: &Batch, id: &JobId) -> bool {
    batch.preparing.is_some() && (batch.steps_alone || needs_steps(config, id))
}

/// Whether the leaf `id` needs a step, through its target or its part.
pub(super) fn needs_steps(config: &Config, id: &JobId) -> bool {
    let (target, _) = id.names();
    !config.runs[target].needs.is_empty() || !config.runs[id.run_name()].needs.is_empty()
}

impl Driver<'_, '_> {
    /// The recipe every ready leaf that needs steps shares, with its staging folder, when the run
    /// runs it once for them all.
    pub(super) fn shared_steps(&self, batch: &Batch) -> Result<Option<Steps<'_>>, Failure> {
        let config = &self.work.loaded.config;
        let Some(recipe) =
            batch
                .graph
                .common_recipe(&config.graph, &self.work.picked.targets, self.work.filter)
        else {
            return Ok(None);
        };
        // Distinct recipes keep their worker-local lock even if reuse leaves just one recipe.
        if self.interrupt.requested()
            || recipe
                .iter()
                .any(|name| fastgate_run::session::shared_paths(&config.steps[name]))
        {
            return Ok(None);
        }
        let staging = self
            .capture
            .begin_staging()
            .map_err(|e| fault(format!("cannot create shared staging folder: {e}")))?;
        let alone = !fastgate_run::session::run_apart(worker_unit(self.lease)?.as_ref());
        Ok(Some(Steps {
            recipe,
            staging,
            alone,
        }))
    }

    /// The threads the shared steps hold while they run: every thread when no ready leaf can run
    /// beside them, else half, rounded up, because every leaf that needs them waits for them.
    pub(super) fn steps_width(&self, batch: &Batch) -> u32 {
        let config = &self.work.loaded.config;
        let beside = !batch.steps_alone
            && batch
                .graph
                .nodes()
                .any(|id| batch.graph.state(id) == Some(State::Ready) && !needs_steps(config, id));
        if beside {
            batch.width.div_ceil(2)
        } else {
            batch.width
        }
    }

    /// Runs the shared steps on `width` threads, and stops at the first that fails. They stop, the
    /// one that runs included, as soon as the run stops its workers: on an interrupt, an abort or
    /// a fail-fast stop, because no leaf that needs them starts after that.
    pub(super) fn run_steps(
        &self,
        steps: Steps<'_>,
        width: u32,
        builds: &super::BuildFolder,
        (dir, abort): (&Folder, &AtomicBool),
    ) -> Done {
        let config = &self.work.loaded.config;
        let share = self.preparation_share(width, builds)?;
        let _adopt = owned::adopt_orphans().map_err(fault)?;
        let project = (self.work.loaded, self.home, self.work.project);
        let (prepared, reports) = crate::languages::of_project(project, None, |languages| {
            Preparation {
                root: &self.work.loaded.root,
                config,
                languages,
                dir,
                staging: steps.staging,
                filter: self.work.filter,
                stop: &|| {
                    abort.load(Ordering::Acquire)
                        || self.interrupt.requested()
                        || fastgate_base::sync::lock(&self.stop).is_some()
                },
            }
            .run(steps.recipe, &share)
        });
        panic_for_test();
        if owned::launches_blocked() {
            return Err(fault("the preparation process tree did not retire"));
        }
        let reports = reports.iter().map(crate::runview::output::step).collect();
        Ok((prepared, reports))
    }

    fn preparation_share(
        &self,
        width: u32,
        builds: &super::BuildFolder,
    ) -> Result<ShareOf, Failure> {
        Ok(ShareOf {
            granted_at_ms: Some(self.lease.record().grant.at_ms),
            width,
            gate_memory: gate_memory(self.lease, builds),
            lease_env: width_env(self.lease, width),
            unit: worker_unit(self.lease)?,
            work_check: std::sync::Arc::new(self.lease.work_check()),
        })
    }
}

/// Panics once the steps ran, in a test build's run that asks for it, so a test can prove that a
/// panic in the steps' supervisor still ends the run.
fn panic_for_test() {
    if std::env::var_os("FG_TEST_RUNTIME").is_some()
        && std::env::var_os("FG_TEST_PANIC_IN_STEPS").is_some()
    {
        panic!("the test asked the shared steps' supervisor to panic");
    }
}
