//! Admission and output ownership for one attempt. A retry uses a fresh physical lease.

use super::{
    Destination, capture, launch, log_file,
    sizing::{self, Sizing},
};
use crate::frame::spec::{Ctx, Failure};
use fastgate_diag::{Diagnostic, codes::queue as code};
use fastgate_queue::launch::{Interrupt, StartWait};
use fastgate_queue::{Finished, Lease, Queue, Request, Wait};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

pub(super) struct Runner<'a, 'ctx> {
    pub ctx: &'a Ctx<'ctx>,
    pub queue: &'a Queue,
    pub argv: &'a [OsString],
    pub interrupt: &'a Interrupt,
    pub wait: Wait,
    pub memory_wait: StartWait,
    pub parity_admission: Option<&'a Path>,
}

pub(super) struct Attempt {
    pub lease: Lease,
    pub finished: Result<Option<Finished>, Failure>,
    pub output: Option<PathBuf>,
    buffer: Option<capture::Buffered>,
}

impl Runner<'_, '_> {
    pub(super) fn start(
        &self,
        req: Request,
        sizing: Option<&Sizing>,
        automatic: bool,
    ) -> Result<Attempt, Failure> {
        let mut lease = self.admit(req)?;
        if self.parity_admission.is_some() && !lease.has_owned_scope() {
            return Err(Diagnostic::error(
                &code::SPECULATION_UNAVAILABLE,
                "postsubmit requires its own verified scope",
            )
            .into());
        }
        if sizing.is_some() && !lease.has_owned_scope() {
            return Err(Diagnostic::error(
                &code::COMMAND_NOT_RUN,
                "`--estimate` requires a grant with its own verified systemd scope",
            )
            .into());
        }
        let path = self.queue.store.output_path(lease.run());
        let log = self.ctx.json.then(|| log_file(&path)).transpose()?;
        let buffer = if !self.ctx.json && automatic && sizing.is_some_and(|s| s.reduced) {
            Some(capture::Buffered::new(self.queue.store.root()).map_err(output_error)?)
        } else {
            None
        };
        let destination = match (&buffer, log) {
            (_, Some(file)) => Destination::Log(&path, file),
            (Some(buffer), None) => Destination::Buffer(buffer),
            _ => Destination::Inherit,
        };
        let mut finished = launch(
            &mut lease,
            self.argv,
            destination,
            self.memory_wait,
            self.interrupt,
            std::os::unix::net::UnixStream::try_clone,
        );
        if sizing.is_some()
            && let Ok(Some(finished)) = &mut finished
        {
            sizing::use_kernel_peak(finished);
        }
        let output = self.ctx.json.then_some(path);
        retain_log(&output);
        Ok(Attempt {
            lease,
            finished,
            output,
            buffer,
        })
    }

    fn admit(&self, req: Request) -> Result<Lease, Failure> {
        let (run, target) = (req.run.clone(), req.target.clone());
        let mut observe = |verdict: &fastgate_queue::schedule::Verdict| {
            self.ctx.admission.observe(&run, &target, verdict)
        };
        let admitted = if self.parity_admission.is_some() {
            self.queue
                .admit_postsubmit(req, self.wait, self.interrupt, &mut observe)
        } else {
            self.queue
                .admit_observed(req, self.wait, self.interrupt, &mut observe)
        };
        admitted.map_err(|mut diagnostic| {
            if let Some(directory) = self.parity_admission {
                crate::commands::land::parity_admission::record(directory, &diagnostic);
            }
            if diagnostic.code.id == code::NEVER_FITS.id {
                diagnostic
                    .notes
                    .push("Reduce `--memory` or the requested minimum `--threads` to fit.".into());
            }
            diagnostic.into()
        })
    }
}

impl Attempt {
    pub(super) fn relay(&mut self) -> Result<(), Failure> {
        self.buffer
            .take()
            .map(capture::Buffered::relay)
            .transpose()
            .map_err(output_error)?;
        Ok(())
    }

    pub(super) fn release(self) -> Result<(), Failure> {
        self.lease.release().map_err(|error| {
            Diagnostic::error(
                &code::QUEUE_IO,
                format!("could not release the exhausted grant: {error}"),
            )
            .into()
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

fn output_error(error: std::io::Error) -> Failure {
    Diagnostic::error(
        &code::QUEUE_IO,
        format!("could not stage estimate output: {error}"),
    )
    .into()
}
