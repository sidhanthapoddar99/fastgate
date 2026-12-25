//! The flags that Go adds to a command by itself, asked once for the whole run.

use super::{Batch, Driver, State};

impl Driver<'_, '_> {
    /// Asks Go once, in the coordinator, for the flags of every ready leaf that reuses no pass, so
    /// its workers take the answers instead of asking again. Go reads its flags from its settings,
    /// not from files a recipe writes, so this need not wait for recipes.
    pub(super) fn command_flags(&self, batch: &Batch) {
        let ready = || {
            batch
                .graph
                .nodes()
                .filter(|id| batch.graph.state(id) == Some(State::Ready))
        };
        if self.interrupt.requested() || ready().nth(1).is_none() {
            return;
        }
        let project = (self.work.loaded, self.home, self.work.project);
        let config = &self.work.loaded.config;
        crate::languages::of_project(project, None, |languages| {
            for id in ready().filter(|id| !batch.starts.contains_key(id.run_name())) {
                languages.prepare_command_flags(&self.work.loaded.root, config, id);
            }
        });
    }
}
