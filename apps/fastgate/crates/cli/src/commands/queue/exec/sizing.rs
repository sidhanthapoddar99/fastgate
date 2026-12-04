use super::Attempt;
use crate::frame::spec::Failure;
use fastgate_diag::{Diagnostic, codes::queue as code};
use fastgate_queue::history::{Measured, MeasuredRun, WorkloadHistory, retry_at_ceiling};
use fastgate_queue::launch::Interrupt;
use fastgate_queue::{Ended, Finished, Lease, Queue, Request, RunId};
use sha2::{Digest, Sha256};
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

pub(super) fn settle_estimate(
    attempt: &Attempt,
    sizing: Option<&Sizing>,
    warnings: &mut Vec<Diagnostic>,
    interrupt: &Interrupt,
) -> Option<u64> {
    let (Some(sizing), Ok(Some(finished))) = (sizing, &attempt.finished) else {
        return None;
    };
    let interrupted = interrupt.requested();
    warnings.extend(sizing.finish(&attempt.lease, finished, interrupted));
    sizing.cap_retry(finished).filter(|_| !interrupted)
}

/// Use the run's own cgroup high-water counter, which also sees peaks between polls.
pub(super) fn use_kernel_peak(finished: &mut Finished) {
    if let Some(sample) = Measured::at_kernel_peak(finished) {
        finished.measured = Some(sample);
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) enum Mode {
    #[default]
    Auto,
    Managed,
    ManagedRebuild,
    Ceiling,
    RebuildCeiling,
}

impl std::str::FromStr for Mode {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "auto" => Ok(Self::Auto),
            "managed" => Ok(Self::Managed),
            "managed-rebuild" => Ok(Self::ManagedRebuild),
            "ceiling" => Ok(Self::Ceiling),
            "rebuild-ceiling" => Ok(Self::RebuildCeiling),
            _ => Err("expected auto, managed, managed-rebuild, ceiling or rebuild-ceiling"),
        }
    }
}

impl Mode {
    pub(super) fn without_protocol(argv: &[OsString], run: &RunId) -> Self {
        // Older CTL wrappers cannot partition a replay's receipts or captured output.
        let [bash, entry, session, ..] = argv else {
            return Self::Auto;
        };
        if Path::new(bash).file_name() == Some(OsStr::new("bash"))
            && Path::new(entry).ends_with("scripts/gate/queue-enter.sh")
            && Path::new(session).file_name() == Some(OsStr::new(run.as_str()))
            && Path::new(session)
                .parent()
                .is_some_and(|parent| parent.ends_with("pending"))
        {
            Self::Ceiling
        } else {
            Self::Auto
        }
    }

    fn rebuild(self) -> bool {
        matches!(self, Self::ManagedRebuild | Self::RebuildCeiling)
    }

    fn at_ceiling(self) -> bool {
        matches!(self, Self::Ceiling | Self::RebuildCeiling)
    }

    pub(super) fn automatic(self) -> bool {
        matches!(self, Self::Auto)
    }
}

pub(super) struct Sizing {
    history: WorkloadHistory,
    width: u32,
    declared: u64,
    requested: u64,
    mode: Mode,
    pub(super) reduced: bool,
}

impl Sizing {
    pub(super) fn load(
        queue: &Queue,
        req: &mut Request,
        key: &str,
        mode: Mode,
    ) -> Result<Self, Failure> {
        if key.is_empty()
            || key.len() > 64
            || !key
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        {
            return Err(Diagnostic::error(
                &fastgate_diag::codes::cli::USAGE,
                "`--estimate` needs a workload name of up to 64 letters, digits, dots, hyphens or underscores",
            )
            .into());
        }
        let width = req.ask.threads_max;
        let mut digest = Sha256::new();
        digest.update(req.worktree.as_os_str().as_bytes());
        digest.update([0]);
        digest.update(req.ask.threads_min.to_le_bytes());
        digest.update(width.to_le_bytes());
        let hash: String = digest
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let target = format!("exec:{key}:{hash}");
        let history = queue
            .store
            .workload_history(&req.project, &target, req.class)?;
        let estimate = if mode.at_ceiling() {
            None
        } else if mode.rebuild() {
            history.rebuild_estimate()
        } else {
            history.estimate()
        };
        let declared = req.ask.memory;
        if let Some(estimate) = estimate {
            estimate.apply(req, 0);
        }
        Ok(Self {
            history,
            width,
            declared,
            requested: req.ask.memory,
            mode,
            reduced: req.ask.memory < declared,
        })
    }

    pub(super) fn cap_retry(&self, finished: &Finished) -> Option<u64> {
        retry_at_ceiling(finished, self.requested, self.declared)
    }

    pub(super) fn finish(
        &self,
        lease: &Lease,
        finished: &Finished,
        interrupted: bool,
    ) -> Vec<Diagnostic> {
        let updated = if interrupted {
            Ok(())
        } else if finished.hard_memory_limit {
            self.history.record_censored_cap(lease.memory())
        } else if self.reduced && should_reset(finished) {
            self.history.invalidate()
        } else {
            self.record(lease, finished)
        };
        updated
            .err()
            .map(|error| Diagnostic::warning(&code::NOT_MEASURED, error.cause))
            .into_iter()
            .collect()
    }

    fn record(&self, lease: &Lease, finished: &Finished) -> fastgate_diag::Result<()> {
        if (self.mode.rebuild() || self.mode.at_ceiling()) && finished.kernel_memory_peak.is_none()
        {
            return Ok(());
        }
        let Some(sample) = MeasuredRun::exited(finished) else {
            return Ok(());
        };
        if self.mode.rebuild() && lease.threads() == self.width {
            self.history
                .record_compile_pass(sample, lease.memory() == self.declared)
        } else if self.mode.at_ceiling() || lease.threads() == self.width {
            self.history.record_pass(sample, None)
        } else {
            Ok(())
        }
    }
}

fn should_reset(finished: &Finished) -> bool {
    match finished.ended {
        Ended::Retired(_) => true,
        Ended::Exited(status) => status.code() == Some(3) || finished.cap_at_peak.is_some(),
        _ => false,
    }
}
