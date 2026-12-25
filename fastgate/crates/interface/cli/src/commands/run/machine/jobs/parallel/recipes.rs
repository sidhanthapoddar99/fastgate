//! What the recipes behind the run's leaves must make, before anyone looks for a pass of one: the
//! key of a target holds what they made.

use super::{Batch, Driver, Failure};
use crate::commands::recipes::Kitchen;
use crate::frame::events::seen::Seen;
use fastgate_base::fs::claimed::Claimed as Folder;
use fastgate_run::session::run_redactor;
use fastgate_workspace::config::JobId;

impl Driver<'_, '_> {
    /// Runs the blocks that a leaf still needs. A leaf whose pass the run's starter found needs none.
    pub(super) fn make_recipes(&self, batch: &mut Batch, dir: &Folder) -> Result<(), Failure> {
        let work = self.work;
        let answered = |name: &str| work.answered.is_some_and(|a| a.passes.contains_key(name));
        let left = batch.graph.nodes().map(JobId::run_name);
        let left: Vec<&str> = left.filter(|name| !answered(name)).collect();
        let reused = |args| crate::selection::reuses_nothing(args, &work.loaded.config);
        let kitchen = Kitchen {
            loaded: work.loaded,
            home: self.home,
            project: work.project,
            lease: self.lease,
            dir: Some(dir),
            redactor: &run_redactor(&work.loaded.config, work.filter),
            fresh: work.args.is_some_and(reused),
            stopped: &|| self.interrupt.requested(),
        };
        let made = kitchen.make(left, &|name, passed| {
            let name = name.to_owned();
            self.publish(None, Seen::Step { name, passed });
        })?;
        batch
            .steps
            .extend(made.steps.iter().map(crate::runview::output::step));
        Ok(())
    }
}
