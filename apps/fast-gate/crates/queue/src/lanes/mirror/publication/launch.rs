//! Bind the launcher and its entered mount to this journaled source grant.

use super::{EnteredSource, SourceGrant, check_projection};
use crate::{Launch, Lease, jobs::lifecycle::AdmittedJob, launch::StartWait};
use fast_gate_diag::{Diagnostic, codes::queue::COMMAND_NOT_RUN};
use fast_gate_observe::probe;
use fast_gate_process::{
    deadline::MonotonicDeadline,
    sandbox::launch::{Authorized, Pending},
};
use rustix::{fd::AsFd, io::Errno};
use std::{collections::BTreeMap, ffi::OsString, io, process::Command, sync::Arc, time::Instant};

impl SourceGrant<'_> {
    /// Start an exact registration in the scope recorded by the lane before it can exec.
    pub fn launch_before(
        &self,
        lease: &mut Lease,
        argv: &[OsString],
        setup: impl FnOnce(&mut Command),
        cutoff: MonotonicDeadline,
    ) -> fast_gate_diag::Result<Launch> {
        self.launch_bound(lease, argv, setup, cutoff, None)
    }

    /// Reserve the admitted job and enroll its lane scope before authorizing the same launch.
    pub fn launch_job_before(
        &self,
        job: &mut AdmittedJob,
        input: &str,
        argv: &[OsString],
        setup: impl FnOnce(&mut Command),
        cutoff: MonotonicDeadline,
    ) -> fast_gate_diag::Result<Launch> {
        self.launch_bound(&mut job.0, argv, setup, cutoff, Some(input))
    }

    fn launch_bound(
        &self,
        lease: &mut Lease,
        argv: &[OsString],
        setup: impl FnOnce(&mut Command),
        cutoff: MonotonicDeadline,
        job_input: Option<&str>,
    ) -> fast_gate_diag::Result<Launch> {
        cutoff.time_left().map_err(|_| {
            Box::new(Diagnostic::error(
                &COMMAND_NOT_RUN,
                "the protected launch deadline expired",
            ))
        })?;
        if lease.registration() != self.registration {
            return Err(Box::new(Diagnostic::error(
                &COMMAND_NOT_RUN,
                "the source grant belongs to another queue registration",
            )));
        }
        self._pins.launch_pinned_with_wait(
            self.generation(),
            lease,
            argv,
            StartWait::Until(cutoff),
            |command| {
                // Keep the manager locator for the outer supervisor. The protected
                // helper receives the sealed payload environment on its control socket.
                let runtime = command
                    .get_envs()
                    .find_map(|(key, value)| match key.to_str() {
                        Some("XDG_RUNTIME_DIR") => value.map(OsString::from),
                        _ => None,
                    });
                command
                    .env_clear()
                    .envs(runtime.map(|dir| ("XDG_RUNTIME_DIR", dir)));
                setup(command);
            },
            job_input,
        )
    }

    pub fn verify_entered_before(
        &self,
        root: impl AsFd,
        deadline: Instant,
    ) -> io::Result<EnteredSource<'_>> {
        let root = rustix::io::fcntl_dupfd_cloexec(root, 0)?;
        let expected = self.provider_root();
        let tree = Arc::clone(self.source.tree.as_ref().ok_or(Errno::STALE)?);
        let identity = probe::within(deadline, move || {
            check_projection(root, expected, tree.paths(), Some(deadline))
        })??;
        Ok(EnteredSource {
            identity,
            grant: self,
        })
    }

    /// Hold the helper's root descriptor through the exact supervisor's verified retirement.
    pub fn authorize_launch(&self, launch: Pending) -> io::Result<SourceExecution<'_>> {
        let cutoff = launch.cutoff();
        let mut entered = None;
        let launch = launch.authorize(|root| {
            let root = rustix::io::fcntl_dupfd_cloexec(root, 0)?;
            let expected = self.provider_root();
            let tree = Arc::clone(self.source.tree.as_ref().ok_or(Errno::STALE)?);
            let identity = crate::bounded_io::read_before(cutoff, move || {
                let deadline = cutoff.advisory(|| {}).ok_or(Errno::OVERFLOW)?;
                check_projection(root, expected, tree.paths(), Some(deadline))
            })?;
            entered = Some(EnteredSource {
                identity,
                grant: self,
            });
            Ok(())
        })?;
        Ok(SourceExecution {
            entered: entered.ok_or(Errno::STALE)?,
            launch,
        })
    }
}

pub struct SourceExecution<'a> {
    entered: EnteredSource<'a>,
    launch: Authorized,
}

impl SourceExecution<'_> {
    pub fn entered(&self) -> &EnteredSource<'_> {
        &self.entered
    }

    pub fn matches_context(
        &self,
        helper: &[u8; 32],
        environment: &BTreeMap<OsString, OsString>,
    ) -> bool {
        self.launch.matches(helper, environment)
    }
}
