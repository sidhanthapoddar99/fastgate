//! A shared recipe runs once, after reuse and before the first wave. Its
//! private staging folder lives as long as the coordinator's capture session.

use super::super::super::{ShareOf, gate_memory, worker_unit};
use super::{Batch, Driver, Failure, State, fault};
use fastgate_base::fs::claimed::Claimed as Folder;
use fastgate_exec::process::owned;
use fastgate_run::session::Preparation;

impl Driver<'_, '_> {
    pub(super) fn prepare(&self, batch: &mut Batch, dir: &Folder) -> Result<(), Failure> {
        let config = &self.work.loaded.config;
        let Some(recipe) =
            batch
                .graph
                .common_recipe(&config.graph, &self.work.picked.targets, self.work.filter)
        else {
            return Ok(());
        };
        // Distinct recipes keep their worker-local lock even if reuse leaves just one recipe.
        if self.interrupt.requested()
            || recipe
                .iter()
                .any(|name| fastgate_run::session::shared_paths(&config.steps[name]))
        {
            return Ok(());
        }
        let staging = self
            .capture
            .begin_staging()
            .map_err(|e| fault(format!("cannot create shared staging folder: {e}")))?;
        let share = self.preparation_share(&batch.builds)?;
        let _adopt = owned::adopt_orphans().map_err(fault)?;
        let project = (self.work.loaded, self.home, self.work.project);
        let (prepared, reports) = crate::languages::of_project(project, None, |languages| {
            let result = Preparation {
                root: &self.work.loaded.root,
                config,
                languages,
                dir,
                staging,
                fresh: fastgate_run::verdict_cache::fresh_steps(
                    config,
                    &self.work.picked.targets,
                    recipe,
                    |name| batch.snapshots.contains_key(name),
                ),
                filter: self.work.filter,
            }
            .run(recipe, &share);
            batch.warnings.extend(languages.go_flags.take_warning());
            result
        });
        if owned::launches_blocked() {
            return Err(fault("the preparation process tree did not retire"));
        }
        batch
            .steps
            .extend(reports.iter().map(crate::runview::output::step));
        batch.prepared = Some(prepared);
        Ok(())
    }

    pub(super) fn command_flags(&self, batch: &Batch) {
        let ready = || {
            batch
                .graph
                .nodes()
                .filter(|id| batch.graph.state(id) == Some(State::Ready))
        };
        if self.interrupt.requested()
            || batch.prepared.as_ref().is_some_and(|p| p.failed.is_some())
            || ready().nth(1).is_none()
        {
            return;
        }
        let project = (self.work.loaded, self.home, self.work.project);
        let config = &self.work.loaded.config;
        crate::languages::of_project(project, None, |languages| {
            for id in ready().filter(|id| !batch.snapshots.contains_key(id.run_name())) {
                languages.prepare_command_flags(&self.work.loaded.root, config, id);
            }
        });
    }

    fn preparation_share(&self, builds: &super::BuildFolder) -> Result<ShareOf, Failure> {
        Ok(ShareOf {
            granted_at_ms: Some(self.lease.record().grant.at_ms),
            width: self.width,
            gate_memory: gate_memory(self.lease, builds),
            lease_env: self.lease.env(),
            unit: worker_unit(self.lease)?,
            work_check: std::sync::Arc::new(self.lease.work_check()),
        })
    }
}
