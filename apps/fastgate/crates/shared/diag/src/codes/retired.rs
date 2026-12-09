//! Codes no fastgate raises any more. `fastgate explain` still answers for each one, so an old log
//! stays readable, and its id is never given to another problem, because a reader of that log would
//! be misled. A retired code keeps its exit class and title; its long form says when it retired and
//! what it meant before.

use crate::{Code, ExitClass};

const BUILDS_SWEEP: Code = Code {
    id: "FG1014",
    exit: ExitClass::CouldNotRun,
    title: "the owned build cache could not be checked",
    explain: "Retired in fastgate 0.1.200. Later versions never report this code, and its id is \
never given to another problem. Before then it meant this:\n\nSweeping an owned build cache needs \
an intact cache and machine queue. The cause names what could not be verified. Inspect the cache \
or wait for its writers to retire, then run the command again.",
    next: Some("fastgate doctor"),
};

const COMPILER_LOAN_BOOKKEEPING: Code = Code {
    id: "FG8028",
    exit: ExitClass::CouldNotRun,
    title: "a compiler CPU loan could not be confirmed",
    explain: "Retired in fastgate 0.1.200. Later versions never report this code, and its id is \
never given to another problem. Before then it meant this:\n\nA nested TypeScript check can borrow \
spare CPU through the queue. When the optional loan cannot be authorized, the check uses its base \
grant. When a return cannot be confirmed, the queue can keep the extra lanes charged until the \
owning lease ends. This warning preserves the check's own result.",
    next: Some("fastgate queue"),
};

const MEMORY_THROTTLED: Code = Code {
    id: "FG8033",
    exit: ExitClass::CouldNotRun,
    title: "the completed job hit its memory cap",
    explain: "Retired in fastgate 0.1.200. Later versions never report this code, and its id is \
never given to another problem. Before then it meant this:\n\nThe retired job proved completion \
with its own report despite hard-limit events. The cap is retained as a lower bound for funding. \
The observed peak cannot size the next run.",
    next: Some("fastgate queue"),
};

pub(crate) const ALL: &[&Code] = &[&BUILDS_SWEEP, &COMPILER_LOAN_BOOKKEEPING, &MEMORY_THROTTLED];
