//! Codes no fastgate raises any more. `fastgate explain` still answers for each one, so an old log
//! stays readable, and its id is never given to another problem, because a reader of that log would
//! be misled. A retired code keeps its exit class and title; its long form says it is retired and what
//! it meant before.

mod databases;

use crate::{Code, ExitClass};

const BUILDS_SWEEP: Code = Code {
    id: "FG1014",
    exit: ExitClass::CouldNotRun,
    title: "the owned build cache could not be checked",
    explain: "Retired. fastgate no longer reports this code, and its id is never given to another \
problem. Before it retired it meant this:\n\nSweeping an owned build cache needs \
an intact cache and machine queue. The cause names what could not be verified. Inspect the cache \
or wait for its writers to retire, then run the command again.",
    next: Some("fastgate doctor"),
};

const OWNS_OVERLAP: Code = Code {
    id: "FG4005",
    exit: ExitClass::Usage,
    title: "two targets' `owns` match one path",
    explain: "Retired. fastgate no longer reports this code, and its id is never given to another \
problem. Before it retired it meant this:\n\nTwo targets claimed the same path through `owns`. \
Project boundaries now allow overlap. An edit selects every applicable boundary.",
    next: Some("fastgate help selection"),
};

const NO_QUEUE: Code = Code {
    id: "FG6028",
    exit: ExitClass::CouldNotRun,
    title: "the run took no share of the machine",
    explain: "Retired. fastgate no longer reports this code, and its id is never given to another \
problem. Before it retired it meant this:\n\nNo machine queue is wired in yet, so the run reserved \
nothing and sized its width from the machine's own thread count. Other runs on the machine may slow \
it. This is a warning; it never changes the exit code.",
    next: Some("fastgate home status"),
};

const SHARED_COMPILES: Code = Code {
    id: "FG6040",
    exit: ExitClass::CouldNotRun,
    title: "shared C and C++ compiles: ccache was fetched, or is missing",
    explain: "Retired. fastgate no longer reports this code, and its id is never given to another \
problem. Before it retired it meant this:\n\nThe worktrees of a project shared compiled C and C++ \
files through ccache, which fastgate fetched once into `tools/ccache` in its home. When that failed, \
the target was compiled without it and its result stayed the same. fastgate now keeps compiled \
files in a store of its own and fetches nothing.",
    next: Some("fastgate help config-files"),
};

const HOLD_RUNNING: Code = Code {
    id: "FG8009",
    exit: ExitClass::Usage,
    title: "a running run cannot be held",
    explain: "Retired. fastgate no longer reports this code, and its id is never given to another \
problem. Before it retired it meant this:\n\nA hold keeps a waiting run from starting. This run already holds its lease and runs, \
and fastgate never pauses work it has started. Use `fastgate queue cancel` with its ID to end it.",
    next: Some("fastgate queue"),
};

const WEIGHT_REFUSED: Code = Code {
    id: "FG8025",
    exit: ExitClass::CouldNotRun,
    title: "systemd did not take the run's CPU weight",
    explain: "Retired. fastgate no longer reports this code, and its id is never given to another \
problem. Before it retired it meant this:\n\nfastgate gives each run's slice a CPU weight before the run starts, so on a busy CPU \
an edit run goes first and a suite yields to it and to work outside fastgate. systemd refused it \
here, so the run went ahead sharing the CPU evenly with everything beside it. The run's own result \
holds. `systemctl --user status` shows whether the user manager works.",
    next: Some("fastgate queue"),
};

const COMPILER_LOAN_BOOKKEEPING: Code = Code {
    id: "FG8028",
    exit: ExitClass::CouldNotRun,
    title: "a compiler CPU loan could not be confirmed",
    explain: "Retired. fastgate no longer reports this code, and its id is never given to another \
problem. Before it retired it meant this:\n\nA nested TypeScript check can borrow \
spare CPU through the queue. When the optional loan cannot be authorized, the check uses its base \
grant. When a return cannot be confirmed, the queue can keep the extra lanes charged until the \
owning lease ends. This warning preserves the check's own result.",
    next: Some("fastgate queue"),
};

const ADMISSION_EXPIRED: Code = Code {
    id: "FG8031",
    exit: ExitClass::CouldNotRun,
    title: "the queue admission deadline expired",
    explain: "Retired. fastgate no longer reports this code, and its id is never given to another \
problem. Before it retired it meant this:\n\nFastgate reached its admission deadline before granting the request. No command \
was launched. The cause includes the last known reason for waiting when one was recorded.",
    next: Some("fastgate queue"),
};

const MEMORY_THROTTLED: Code = Code {
    id: "FG8033",
    exit: ExitClass::CouldNotRun,
    title: "the completed job hit its memory cap",
    explain: "Retired. fastgate no longer reports this code, and its id is never given to another \
problem. Before it retired it meant this:\n\nThe retired job proved completion \
with its own report despite hard-limit events. The cap is retained as a lower bound for funding. \
The observed peak cannot size the next run.",
    next: Some("fastgate queue"),
};

const SHARE_CLAMPED: Code = Code {
    id: "FG8026",
    exit: ExitClass::Usage,
    title: "the configured share was clamped",
    explain: "Retired. fastgate no longer reports this code, and its id is never given to another \
problem. Before it retired it meant this:\n\nA project's `[share]` could only reduce the machine's \
budget, and a checkout's own share could only reduce its project's. A value above either limit was \
read as that limit. fastgate no longer reads `[share]`: a run may use the whole machine except what \
`[reserve]` in the global config keeps free.",
    next: Some("fastgate config migrate"),
};

const ALL: &[&Code] = &[
    &BUILDS_SWEEP,
    &OWNS_OVERLAP,
    &NO_QUEUE,
    &SHARED_COMPILES,
    &HOLD_RUNNING,
    &WEIGHT_REFUSED,
    &COMPILER_LOAN_BOOKKEEPING,
    &ADMISSION_EXPIRED,
    &SHARE_CLAMPED,
    &MEMORY_THROTTLED,
];

/// Every retired code, in no order.
pub(crate) fn all() -> impl Iterator<Item = &'static Code> {
    ALL.iter().copied().chain(databases::ALL)
}
