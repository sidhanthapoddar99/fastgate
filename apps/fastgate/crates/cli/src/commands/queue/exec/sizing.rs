use crate::frame::spec::Failure;
use fastgate_diag::{Diagnostic, codes::queue as code};
#[cfg(target_os = "linux")]
use fastgate_queue::history::Measured;
use fastgate_queue::history::{MeasuredRun, WorkloadHistory};
use fastgate_queue::{Finished, Queue, Request};
use sha2::{Digest, Sha256};

/// Use the run's own cgroup high-water counter, which also sees peaks between polls.
#[cfg(target_os = "linux")]
pub(super) fn use_kernel_peak(finished: &mut Finished) {
    if let Some(sample) = Measured::at_kernel_peak(finished) {
        finished.measured = Some(sample);
    }
}

pub(super) struct Sizing(WorkloadHistory);

impl Sizing {
    pub(super) fn load(queue: &Queue, req: &mut Request, key: &str) -> Result<Self, Failure> {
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
        #[cfg(not(target_os = "linux"))]
        {
            digest.update(std::env::consts::OS);
            digest.update([0]);
            digest.update(std::env::consts::ARCH);
            digest.update([0]);
        }
        digest.update(req.worktree.as_os_str().as_encoded_bytes());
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
        if let Some(estimate) = history.estimate() {
            estimate.apply(req, 0);
        }
        Ok(Self(history))
    }

    pub(super) fn record(&self, finished: &Finished) -> Option<Diagnostic> {
        let sample = MeasuredRun::exited(finished)?;
        self.0
            .record_pass(sample)
            .err()
            .map(|error| Diagnostic::warning(&code::NOT_MEASURED, error.cause))
    }
}
