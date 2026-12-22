//! Authenticate the worker process that consumes a grant after the exec gate.

use super::ack::{Start, read_ack};
use crate::Lease;
use crate::machine::procs;
use fastgate_diag::{Diagnostic, Result, codes::queue as code};
use std::path::Path;
use std::time::{Duration, Instant};

impl Lease {
    /// Proves that this process is the command the lease's recorded launcher started, by its birth
    /// in the launch receipt, and remembers it.
    pub(crate) fn verify_worker(&mut self) -> Result<()> {
        self.prove_own_command()?;
        self.own_command = true;
        Ok(())
    }

    fn prove_own_command(&self) -> Result<()> {
        let registration = self.record().ticket.registration();
        let launch = self.store.registered_launch(&registration)?;
        // The coordinator may have grown the run since this process read its lease.
        if launch.runner_memory(self.record())? < self.runner_memory() {
            return Err(refused("the runner's memory reservation changed"));
        }
        if !matches!(
            crate::store::LaunchPhase::read(&launch),
            crate::store::LaunchPhase::Started { .. }
        ) || !launch.owns_worker_parent().map_err(|why| refused(&why))?
        {
            return Err(refused("its parent is not the recorded launcher"));
        }
        let ack = launch
            .ack
            .as_deref()
            .filter(|name| {
                Path::new(name)
                    .file_name()
                    .is_some_and(|file| file == *name)
            })
            .ok_or_else(|| refused("the launch acknowledgement is missing"))?;
        let path = self.store.dir("launch").join(ack);
        let me = procs::this_process()?;
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            let found =
                fastgate_base::bounded_io::within(Some(end), || read_ack(&path, registration.seq))
                    .map_err(|why| refused(&why.to_string()))?;
            match found.map(|ack| ack.start) {
                Some(Start::Started(pid, start)) if (pid, start) == me => return Ok(()),
                None | Some(Start::Authorizing) if Instant::now() < end => {
                    fastgate_base::trace::record_poll_wakeup();
                    std::thread::sleep(Duration::from_millis(5));
                }
                _ => {
                    return Err(refused(
                        "the launch acknowledgement names no matching worker",
                    ));
                }
            }
        }
    }
}

fn refused(why: &str) -> Box<Diagnostic> {
    Diagnostic::error(
        &code::COMMAND_NOT_RUN,
        format!("cannot verify the worker: {why}"),
    )
    .into()
}
