use crate::frame::spec::Failure;
use fastgate_diag::{Diagnostic, codes::queue as code};
use fastgate_queue::history::{MeasuredRun, WorkloadHistory};
use fastgate_queue::{Ended, Finished, Lease, Queue, Request};
use sha2::{Digest, Sha256};
use std::os::unix::ffi::OsStrExt;

pub(super) struct Sizing {
    history: WorkloadHistory,
    width: u32,
    reduced: bool,
}

impl Sizing {
    pub(super) fn load(queue: &Queue, req: &mut Request, key: &str) -> Result<Self, Failure> {
        if key.is_empty()
            || key.len() > 64
            || !key.bytes().all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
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
        let history = queue.store.workload_history(&req.project, &target, req.class)?;
        let estimate = history.estimate();
        let declared = req.ask.memory;
        if let Some(estimate) = estimate {
            req.ask.memory = estimate.bounded_memory(declared);
            req.expected_ms = Some(estimate.wall_ms);
        }
        Ok(Self {
            history,
            width,
            reduced: req.ask.memory < declared,
        })
    }

    pub(super) fn finish(&self, lease: &Lease, finished: &Finished, interrupted: bool) -> Vec<Diagnostic> {
        let retry_cold = match finished.ended {
            Ended::Retired(_) => true,
            Ended::Exited(status) => status.code() == Some(3) || finished.cap_at_peak.is_some(),
            _ => false,
        };
        let updated = if self.reduced && retry_cold && !interrupted {
            // A changed or underestimated workload can try its declared budget next time.
            self.history.invalidate()
        } else if !interrupted && lease.threads() == self.width {
            MeasuredRun::exited(finished)
                .map_or(Ok(()), |sample| self.history.record_pass(sample, None))
        } else {
            Ok(())
        };
        updated
            .err()
            .map(|error| Diagnostic::warning(&code::NOT_MEASURED, error.cause))
            .into_iter()
            .collect()
    }
}
