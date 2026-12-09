//! Admission and output ownership for one command.

use super::{Destination, launch, log_file, sizing};
use crate::frame::spec::{Ctx, Failure};
use fastgate_diag::codes::queue as code;
use fastgate_queue::launch::{Interrupt, StartWait};
use fastgate_queue::{Finished, Lease, Queue};
use fastgate_schedule::{Request, Wait};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

pub(super) struct Runner<'a, 'ctx> {
    pub ctx: &'a Ctx<'ctx>,
    pub queue: &'a Queue,
    pub argv: &'a [OsString],
    pub interrupt: &'a Interrupt,
    pub wait: Wait,
    pub memory_wait: StartWait,
    pub logs: &'a Path,
}

pub(super) struct Attempt {
    pub lease: Lease,
    pub finished: Result<Option<Finished>, Failure>,
    pub output: Option<PathBuf>,
}

impl Runner<'_, '_> {
    pub(super) fn start(&self, req: Request, estimate: bool) -> Result<Attempt, Failure> {
        let mut lease = self.admit(req)?;
        let log = self
            .ctx
            .json
            .then(|| log_file(self.logs, lease.run()))
            .transpose()?;
        let (destination, output) = match log {
            Some((file, ref path)) => (Destination::Log(path, file), Some(path.clone())),
            None => (Destination::Inherit, None),
        };
        let mut finished = launch(
            &mut lease,
            self.argv,
            destination,
            self.memory_wait,
            self.interrupt,
            std::os::unix::net::UnixStream::try_clone,
        );
        if estimate && let Ok(Some(finished)) = &mut finished {
            sizing::use_kernel_peak(finished);
        }
        retain_log(&output);
        Ok(Attempt {
            lease,
            finished,
            output,
        })
    }

    fn admit(&self, req: Request) -> Result<Lease, Failure> {
        let (run, target) = (req.run.clone(), req.target.clone());
        let admitted = self
            .queue
            .admit_observed(req, self.wait, self.interrupt, &mut |verdict| {
                self.ctx.admission.observe(&run, &target, verdict)
            });
        admitted.map_err(|mut diagnostic| {
            if diagnostic.code.id == code::NEVER_FITS.id {
                diagnostic
                    .notes
                    .push("Reduce `--memory` or the requested minimum `--threads` to fit.".into());
            }
            diagnostic.into()
        })
    }
}

fn retain_log(output: &Option<PathBuf>) {
    if let Some(path) = output {
        let _ = std::fs::File::options()
            .write(true)
            .open(path)
            .and_then(|file| file.set_modified(std::time::SystemTime::now()));
    }
}
