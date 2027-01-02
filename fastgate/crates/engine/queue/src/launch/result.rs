use super::{HandoffWait, MEMORY_BUDGET_KILLED, STALLED_AT_LIMIT, TempUsage, write_cap};
use crate::history::Measured;
use fastgate_diag::{Code, Diagnostic, codes::queue as code};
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

/// The code a retirement is reported under, told by the words it begins with: a kill at the memory
/// budget has its own, apart from the write cap and the memory floor.
pub fn retirement_code(why: &str) -> &'static Code {
    if why.starts_with(write_cap::EXCEEDED) {
        &code::COMMAND_NOT_RUN
    } else if why.starts_with(MEMORY_BUDGET_KILLED) {
        &code::MEMORY_BUDGET_KILLED
    } else {
        &code::FLOOR_BROKEN
    }
}

/// A finished command.
#[derive(Debug)]
pub struct Finished {
    pub ended: Ended,
    pub wall_ms: u64,
    /// What the run's slice measured; `None` without a slice of its own.
    pub measured: Option<Measured>,
    /// Verified kernel high-water mark of the owned slice, including reclaimable cache.
    pub kernel_memory_peak: Option<u64>,
    /// Processes still in the slice after the grace, which were stopped.
    pub left: usize,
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
    /// What a disk that fell below its floor while the command ran had left, and that floor.
    pub disk_low: Option<String>,
    /// Why the session's sweep ledger could not be updated while the command ran.
    pub ledger_warning: Option<String>,
}

impl Finished {
    pub fn memory_censored(&self) -> bool {
        self.hard_memory_limit || self.memory_max_events > 0
    }

    /// Whether the run was stopped because it used all of its own grant, or stalled for want of
    /// more. A stop for the machine's floor says that the machine ran short, not that the run needs
    /// more.
    pub fn stopped_at_cap(&self) -> bool {
        let own = [MEMORY_BUDGET_KILLED, STALLED_AT_LIMIT];
        matches!(&self.ended, Ended::Retired(why)
            if self.hard_memory_limit || own.iter().any(|said| why.starts_with(said)))
    }

    /// A recipe that overran its reservation, or a memory stop while using the RAM cache.
    /// Ordinary command failures still stand.
    pub fn retry_recipe_on_disk(&self) -> bool {
        use super::temp::Recipe;
        let Some(temp) = &self.temp else { return false };
        match temp.recipe {
            Recipe::None => false,
            Recipe::Used => self.stopped_at_cap(),
            Recipe::Over => matches!(self.ended, Ended::Retired(_) | Ended::Exited(_)),
        }
    }

    /// The warnings a run earns: a disk fell below its floor, the run reached its memory limit
    /// and still ended with `success`, or the session ledger could not be updated.
    pub fn warnings(&self, success: i32) -> impl Iterator<Item = Diagnostic> {
        let low = self
            .disk_low
            .as_ref()
            .map(|low| Diagnostic::warning(&code::DISK_LOW, format!("{low}. The run went on")));
        low.into_iter()
            .chain(self.limit_warning(success))
            .chain(self.ledger_warning())
    }

    /// Warning emitted when the session's sweep ledger could not be updated (non-fatal).
    pub fn ledger_warning(&self) -> Option<Diagnostic> {
        self.ledger_warning.as_ref().map(|why| {
            Diagnostic::warning(
                &code::QUEUE_IO,
                format!("the session ledger could not be updated: {why}"),
            )
            .about("the session ledger")
        })
    }

    fn limit_warning(&self, success: i32) -> Option<Diagnostic> {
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
