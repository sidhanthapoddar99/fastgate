//! The amount of completed child evidence one recording may hold before its results are taken.

use fastgate_observe::{Base, Kernel, Outcome, Question, QuestionLog};

// Bound the collector independently of the trace reader's per-launch limits. Leave room for
// the in-flight traces, checker reports, and the temporary copy made while joining a part.
const LIMIT: usize = 64 * 1024 * 1024;
pub(super) const REFUSAL: &str = "aggregate recording allowance exceeded";

#[derive(Default)]
pub(super) struct Retention {
    used: usize,
}

impl Retention {
    pub(super) fn reserve(&mut self, log: &QuestionLog) -> Option<usize> {
        let bytes = measured(log)?;
        let used = self.used.checked_add(bytes).filter(|used| *used <= LIMIT)?;
        self.used = used;
        Some(bytes)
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
    ]
    .into_iter()
    .try_fold(0_usize, usize::checked_add)?;
    log.questions()
        .iter()
        .chain(log.outputs())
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
    };
    let outcome = match &question.outcome {
        Outcome::Ok => 0,
        Outcome::Error(errno) => errno.capacity(),
    };
    [
        4 * size_of::<Question>() + 128,
        base,
        kernel,
        outcome,
        question.path.capacity(),
        question.flags.capacity(),
    ]
    .into_iter()
    .try_fold(total, usize::checked_add)
}
