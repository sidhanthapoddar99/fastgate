//! A producer's leader in a Job: its process handle. A watcher waits on the handle and then reads
//! the exit code, which leaves the handle open, so the process stays known until its Job's census
//! shows the tree gone and the leader is released.

use super::{Ending, Leader, LeaderOs};
use crate::isolation::job::{JobChild, producer::telemetry::Watch};
use std::sync::Arc;

/// A started producer's process, held open until it is reaped.
pub(crate) struct JobLeader {
    child: JobChild,
    watch: Option<Arc<Watch>>,
}

impl From<JobLeader> for Leader {
    fn from(leader: JobLeader) -> Self {
        Leader {
            os: LeaderOs::Job(leader),
        }
    }
}

/// The leader of a producer already let run.
impl Leader {
    pub(crate) fn in_job(child: JobChild, watch: Option<Arc<Watch>>) -> Self {
        JobLeader { child, watch }.into()
    }
}

impl JobLeader {
    pub(super) fn id(&self) -> u32 {
        self.child.identity().pid
    }

    /// Blocks until the leader ended, leaving its handle open.
    pub(super) fn wait_ended(&self) -> Result<Ending, String> {
        if let Some(watch) = &self.watch {
            watch.until_exit(self.id());
        }
        self.child
            .wait()
            .map(exit_code)
            .map_err(|why| format!("the producer's exit could not be read: {why}"))
    }

    /// Releases the leader once its tree retired. A leader still running is never released.
    pub(super) fn reap(self) -> Result<(), String> {
        match self.child.try_wait() {
            Ok(Some(_)) => Ok(()),
            Ok(None) => Err(format!("producer {} was still running", self.id())),
            Err(why) => Err(format!(
                "producer {}'s exit could not be read: {why}",
                self.id()
            )),
        }
    }
}

/// A Windows exit code is 32 bits with no sign; its bits are kept as they are.
fn exit_code(code: u32) -> Ending {
    Ending::Exited(i32::from_ne_bytes(code.to_ne_bytes()))
}

impl std::fmt::Debug for JobLeader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JobLeader")
            .field("pid", &self.id())
            .finish()
    }
}
