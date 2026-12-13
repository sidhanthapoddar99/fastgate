use super::{HandoffWait, PayloadTiming, TempUsage};
use crate::history::Measured;
use fastgate_diag::{Diagnostic, codes::queue as code};
use std::process::ExitStatus;

/// How the command ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ended {
    Exited(ExitStatus),
    /// A cancel ended it; its status, when it had started.
    Cancelled(Option<ExitStatus>),
    /// It could not be started: why.
    NotRun(String),
    /// A runtime resource limit stopped the run: why.
    Retired(String),
}

/// A finished command.
#[derive(Debug)]
pub struct Finished {
    pub ended: Ended,
    /// The acknowledged payload's status even when memory evidence overrides its verdict.
    pub payload_status: Option<ExitStatus>,
    pub wall_ms: u64,
    /// From payload authorization to observed exit. Older launchers do not report this.
    pub payload_timing: Option<PayloadTiming>,
    /// What the run's slice measured; `None` without a slice of its own.
    pub measured: Option<Measured>,
    /// Verified kernel high-water mark of the owned slice, including reclaimable cache.
    pub kernel_memory_peak: Option<u64>,
    /// Processes still in the slice after the grace, which were stopped.
    pub left: usize,
    /// What the starter could not do and the run went on without.
    pub warnings: Vec<String>,
    /// A verified owned cap that recorded a new max event and reached its limit on a failed run.
    pub cap_at_peak: Option<u64>,
    /// The retired run recorded a max or OOM event at its own verified hard memory cap.
    pub hard_memory_limit: bool,
    /// Hard-limit events from the verified owned slice and its launcher scope.
    pub memory_max_events: u64,
    /// Sampled tmpfs use of the owned lease, when there was one.
    pub temp: Option<TempUsage>,
    /// The acknowledged write cap source for an opt-in run.
    pub write_cap: Option<&'static str>,
    /// The time and last reason for retries before confirmed exec.
    pub handoff_wait: Option<HandoffWait>,
    /// Why `measured` is `None`, when that is known.
    pub unmeasured: Option<String>,
}

impl Finished {
    pub fn memory_censored(&self) -> bool {
        self.hard_memory_limit || self.memory_max_events > 0
    }

    /// The warning a run earns when it reached its memory limit and still ended with `success`.
    pub fn limit_warning(&self, success: i32) -> Option<Diagnostic> {
        let passed = matches!(&self.ended, Ended::Exited(status) if status.code() == Some(success));
        (passed && self.memory_max_events > 0).then(|| {
            Diagnostic::warning(
                &code::MEMORY_LIMIT_REACHED,
                format!(
                    "the run reached its memory limit {} times, which can slow it down; its \
                     result holds",
                    self.memory_max_events
                ),
            )
        })
    }
}
