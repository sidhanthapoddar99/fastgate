//! The amount of completed child evidence one recording may hold before its results are taken.

use fastgate_observe::{Base, Kernel, Outcome, Question, QuestionLog};

// Bound the collector independently of the trace reader's per-launch limits. Leave room for
// the in-flight traces, checker reports, and the temporary copy made while joining a part.
const MIB: usize = 1024 * 1024;
const BASE_LIMIT: usize = 64 * MIB;
const MAX_LIMIT: usize = 256 * MIB;
const BYTES_PER_FILE: usize = 64 * 1024;
pub(super) const REFUSAL: &str = "aggregate recording allowance exceeded";

pub(super) struct Retention {
    used: usize,
    limit: usize,
}

impl Default for Retention {
    fn default() -> Self {
        Self {
            used: 0,
            limit: BASE_LIMIT,
        }
    }
}

impl Retention {
    pub(super) fn for_workload(file_count: usize, memory_bytes: u64) -> Self {
        // The file list estimates demand. The worker grant and hard cap constrain it
        // independently, even if the input inventory contains many unused files.
        let demand = BASE_LIMIT.saturating_add(file_count.saturating_mul(BYTES_PER_FILE));
        let funded = usize::try_from(memory_bytes / 4).unwrap_or(usize::MAX);
        Self {
            used: 0,
            limit: demand.min(funded).min(MAX_LIMIT),
        }
    }

    pub(super) fn reserve(&mut self, log: &QuestionLog) -> Option<usize> {
        let bytes = measured(log)?;
        self.reserve_bytes(bytes)?;
        Some(bytes)
    }

    pub(super) fn available(&self) -> usize {
        self.limit - self.used
    }

    pub(super) fn reserve_bytes(&mut self, bytes: usize) -> Option<()> {
        if bytes > self.available() {
            return None;
        }
        self.used += bytes;
        Some(())
    }

    pub(super) fn release(&mut self, bytes: usize) {
        self.used -= bytes;
    }
}

fn measured(log: &QuestionLog) -> Option<usize> {
    // Allow for the vectors' spare capacity, minimum allocations and allocator overhead.
    let fixed = 4 * size_of::<QuestionLog>() + 128;
    let header = [
        fixed,
        log.root().as_os_str().len(),
        log.cwd().as_os_str().len(),
        log.retained_vector_bytes()?,
    ]
    .into_iter()
    .try_fold(0_usize, usize::checked_add)?;
    log.questions()
        .iter()
        .chain(log.outputs())
        .chain(log.projected_openings())
        .try_fold(header, charge_question)
}

fn charge_question(total: usize, question: &Question) -> Option<usize> {
    let base = match &question.base {
        Base::Root => 0,
        Base::Cwd(path) | Base::Descriptor(path) => path.capacity(),
    };
    let kernel = match &question.kernel {
        None => 0,
        Some(Kernel::Path(path) | Kernel::Deleted(path)) => path.capacity(),
        Some(Kernel::Object(name)) => name.capacity(),
        Some(Kernel::FileSystem { .. }) => 0,
    };
    let outcome = match &question.outcome {
        Outcome::Ok => 0,
        Outcome::Error(errno) => errno.capacity(),
    };
    [
        // Leave room for a joined copy and minimum path allocations.
        3 * size_of::<Question>() + 128,
        base,
        kernel,
        outcome,
        question.path.capacity(),
        question.flags.capacity(),
    ]
    .into_iter()
    .try_fold(total, usize::checked_add)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_large_inventory_cannot_expand_past_the_grant_or_hard_cap() {
        assert_eq!(
            Retention::for_workload(usize::MAX, 128 * MIB as u64).limit,
            32 * MIB
        );
        assert_eq!(
            Retention::for_workload(usize::MAX, u64::MAX).limit,
            MAX_LIMIT
        );
        assert_eq!(Retention::for_workload(0, u64::MAX).limit, BASE_LIMIT);
    }

    #[test]
    fn projected_openings_are_charged_like_other_retained_questions() {
        let question = Question {
            order: 1,
            pid: 1,
            call: "open",
            act: fastgate_observe::Act::Open,
            base: Base::Root,
            path: "/proc/self/cgroup".into(),
            follow: fastgate_observe::Follow::Follow,
            flags: "O_RDONLY".into(),
            outcome: Outcome::Ok,
            kernel: None,
        };
        let log = QuestionLog::from_parts("/p".into(), "/p".into(), Vec::new(), Vec::new(), 0);
        let regular = QuestionLog::from_parts(
            "/p".into(),
            "/p".into(),
            vec![question.clone()],
            Vec::new(),
            0,
        );
        let projected = log.with_launch_evidence(None, vec![question], Vec::new());
        assert_eq!(measured(&projected).unwrap(), measured(&regular).unwrap());
    }
}
