//! Codes for the machine queue: the reserve, leases and `fastgate queue`, `FG8000` to `FG8999`.
//! Add each new code to `ALL`.

use crate::{Code, ExitClass};

pub const MACHINE_UNREADABLE: Code = Code {
    id: "FG8001",
    exit: ExitClass::CouldNotRun,
    title: "the machine's free memory or CPU could not be read",
    explain: "Before a run starts, fastgate reads how much memory and CPU the machine has free, from \
`/proc/meminfo`, `/proc/loadavg`, the pressure files under `/proc/pressure` and the cgroup limits \
above this process. One of them could not be read or holds something fastgate does not understand, \
so it cannot tell whether the run fits beside everything else, and it does not start the run. The \
message names the file. On a system without `/proc`, such as macOS, the queue is not supported yet.",
    next: Some("fastgate queue --help"),
};

pub const QUEUE_IO: Code = Code {
    id: "FG8002",
    exit: ExitClass::CouldNotRun,
    title: "the queue's files could not be read or written",
    explain: "The queue keeps its state in files under the account's `.fastgate-queue/`: one lease \
per running run, one ticket per waiting run, and the holds; and the peaks runs measured under \
`queue/` in fastgate's home. One of them could not be created, locked, \
read or moved. The message names the path and the operating system's reason, such as a full disk or \
a missing permission. Nothing was started.",
    next: Some("fastgate home status"),
};

pub const UNREADABLE_ENTRY: Code = Code {
    id: "FG8003",
    exit: ExitClass::CouldNotRun,
    title: "a live lease or ticket cannot be read",
    explain: "A run that is still alive holds a lease or a ticket file this fastgate cannot read, so \
it cannot know how much of the machine that run holds, and it admits nothing rather than guess. A \
queue file only ever gains fields, so this means the file is damaged, or a fastgate that broke the \
format wrote it. The message names the file. Waiting runs wait on it rather than guess, and \
`fastgate queue` lists it. When its run ends, the file is set aside on its own; `fastgate queue \
cancel` with the run's ID ends its command now.",
    next: Some("fastgate queue"),
};

pub const WOULD_WAIT: Code = Code {
    id: "FG8004",
    exit: ExitClass::CouldNotRun,
    title: "the run would wait, and --no-wait was given",
    explain: "The machine has no room for the run now: other runs hold its share, or free memory is \
below the floor. With `--no-wait` the run does not wait in the queue; it exits 3 and says what it \
waits for and its place. Run it again later, or without `--no-wait` to wait for its turn. \
`fastgate queue` shows what runs and what waits.",
    next: Some("fastgate queue"),
};

pub const CANCELLED: Code = Code {
    id: "FG8005",
    exit: ExitClass::CouldNotRun,
    title: "the run was cancelled",
    explain: "`fastgate queue cancel` named this run, or its project. A waiting run left the queue \
without running anything. A live launcher retires its processes, and an orphaned slice is retired \
through its systemd invocation. A cancel that arrives before launch prevents the command from starting.",
    next: Some("fastgate queue"),
};

pub const NEVER_FITS: Code = Code {
    id: "FG8006",
    exit: ExitClass::Usage,
    title: "the run asks for more than fastgate may ever use",
    explain: "The run asks for more threads, memory or slots than fastgate's whole budget: the \
machine minus the reserve that `[reserve]` in the global config keeps free, and for a project \
with `[share]` its own cap. It would wait forever, so it does not wait at all. Ask for less, with \
fewer threads or a smaller `--memory`, or lower the reserve or raise the project's share.",
    next: Some("fastgate queue"),
};

pub const NO_SUCH_RUN: Code = Code {
    id: "FG8007",
    exit: ExitClass::Usage,
    title: "no run in the queue has this ID",
    explain: "`fastgate queue why`, `hold`, `release` and `cancel` take the ID of a run that waits or \
runs now, as `fastgate queue` lists it, or `--project` with a project ID. No run in the queue has \
this ID: it may have finished already.",
    next: Some("fastgate queue"),
};

pub const BAD_RUN_ID: Code = Code {
    id: "FG8008",
    exit: ExitClass::Usage,
    title: "a run ID is not valid",
    explain: "A run ID names the run's files in the queue, so it is 1 to 64 ASCII letters, digits, \
`-`, `_` and `.`, and starts with a letter or a digit.",
    next: Some("fastgate queue"),
};

pub const ALREADY_RUNNING: Code = Code {
    id: "FG8009",
    exit: ExitClass::Usage,
    title: "a running run cannot be held",
    explain: "A hold keeps a waiting run from starting. This run already holds its lease and runs, \
and fastgate never pauses work it has started. Use `fastgate queue cancel` with its ID to end it.",
    next: Some("fastgate queue"),
};

pub const COMMAND_FAILED: Code = Code {
    id: "FG8010",
    exit: ExitClass::Failed,
    title: "the command under the lease failed",
    explain: "`fastgate queue exec` ran the command once its lease was granted, and the command \
exited with a code other than 0. Its own output says why. The lease was held until every process \
the command started had exited.",
    next: Some("fastgate queue"),
};

pub const COMMAND_NOT_RUN: Code = Code {
    id: "FG8011",
    exit: ExitClass::CouldNotRun,
    title: "the command under the lease could not run to its end",
    explain: "`fastgate queue exec` was granted its lease, but the command could not be started, or \
a signal ended it before it exited on its own, so nothing it checks is known. The message names the \
command and the reason.",
    next: Some("fastgate queue"),
};

pub const NOT_MEASURED: Code = Code {
    id: "FG8012",
    exit: ExitClass::CouldNotRun,
    title: "the run's memory was not measured",
    explain: "fastgate measures a run's peak memory and CPU time in a cgroup scope of its own, made \
with `systemd-run --user --scope`. No scope could be made here, often because no user systemd \
runs, so the run went ahead unmeasured: its estimate for next time is not corrected, and while it \
runs the queue counts its full grant. This is a warning; the run's result stands.",
    next: Some("fastgate queue"),
};

pub const BAD_AMOUNT: Code = Code {
    id: "FG8013",
    exit: ExitClass::Usage,
    title: "a share of the machine is not written as one",
    explain: "A thread count is a whole number, such as `8`, or a percentage of the machine, such as \
`25%`. A memory size is a number with a unit, `KiB`, `MiB`, `GiB` or `TiB`, such as `16GiB` or \
`1.5GiB`, or a percentage, such as `20%`. A percentage is a whole number from 0 to 100. The \
message names the key and what is wrong with the value.",
    next: Some("fastgate config schema --global"),
};

pub const NO_BUDGET: Code = Code {
    id: "FG8014",
    exit: ExitClass::Usage,
    title: "the reserve leaves fastgate nothing to run with",
    explain: "`[reserve]` in the global config keeps so much of the machine free that no thread or no \
memory is left for fastgate's own runs, or gives the whole budget to the edit lane, so some run \
would wait forever. Lower `reserve.cpu`, `reserve.memory` or `reserve.edit-lane`. A percentage \
always leaves fastgate one thread and suites one thread; a count is taken as written. `fastgate \
queue` shows the machine's size and the budget the reserve leaves.",
    next: Some("fastgate queue"),
};

pub const SIGNAL_FAILED: Code = Code {
    id: "FG8015",
    exit: ExitClass::CouldNotRun,
    title: "a cancelled run's processes could not be stopped",
    explain: "`fastgate queue cancel` marks the run cancelled, then wakes its launcher or retires its \
verified systemd invocation. This failed because the launcher, its recorded processes, or the \
invocation could not be reached. A live launcher still ends its run when it reads the mark. \
The lease remains held until retirement can be verified.",
    next: Some("fastgate queue"),
};

pub const RUN_IN_QUEUE: Code = Code {
    id: "FG8016",
    exit: ExitClass::Usage,
    title: "a run with this ID is already in the queue",
    explain: "Each run in the queue has its own ID, because its ticket and lease files are named by \
it. A run with this ID already waits or runs. Leave `--run` out to get a new ID, or wait until that \
run ends.",
    next: Some("fastgate queue"),
};

pub const BAD_POOL: Code = Code {
    id: "FG8017",
    exit: ExitClass::Usage,
    title: "a connection pool's name or count is malformed",
    explain: "A run claims database connections from a pool named by its server's identity, which \
must be letters, digits and `._:-`, because the grant is listed in `FASTGATE_LEASE_SLOTS` as \
`name=count` joined by commas. A run claims at least one connection per thread.",
    next: Some("fastgate queue"),
};

pub const BAD_ASK: Code = Code {
    id: "FG8018",
    exit: ExitClass::Usage,
    title: "a run's ask is malformed",
    explain: "A run asks for a range of threads and an amount of memory. The least it takes must be \
at least one thread and no more than the most, and its memory must be above zero. The message names \
what is wrong. Nothing was started.",
    next: Some("fastgate queue exec --help"),
};

pub const ASKS_MORE: Code = Code {
    id: "FG8019",
    exit: ExitClass::Usage,
    title: "a run inside another run asks for more than that run holds",
    explain: "A run started inside another run's lease shares that run's threads and memory; it \
takes no second share, because two shares for one process tree would let it wait on itself. It asked \
for more threads or memory than the enclosing run holds, so it could never get them. Ask for less, or \
give the enclosing run more. Named slots and locks the enclosing run does not hold are claimed for it \
in the queue instead.",
    next: Some("fastgate queue"),
};

pub const LEFT_BEHIND: Code = Code {
    id: "FG8020",
    exit: ExitClass::Failed,
    title: "the command left processes running, and they were stopped",
    explain: "A run's command runs in a systemd slice of its own, and the run's lease lasts while \
the slice holds a process. When the command exited, processes it started were still running a few \
seconds later, so fastgate stopped the slice, which ended them. A server or build daemon meant to \
outlive one run must be started outside fastgate's process tree. This is a warning; \
the run's result stands.",
    next: Some("fastgate queue exec --help"),
};

pub const ESTIMATE_ABOVE: Code = Code {
    id: "FG8021",
    exit: ExitClass::Failed,
    title: "the default memory cap exceeds what the run can be granted",
    explain: "The run's default hard cap is above fastgate's budget, the project's share, or a \
cgroup limit. The cap is lowered to what those limits allow. A suite waits to run alone at the \
lower cap. An edit run keeps its requested sharing policy. Free memory under those limits can \
change how long the run waits. This is a warning.",
    next: Some("fastgate queue"),
};

pub const NETWORK_FS: Code = Code {
    id: "FG8022",
    exit: ExitClass::CouldNotRun,
    title: "the queue requires a proven local filesystem",
    explain: "The machine queue uses file locks and kernel boot IDs to track runs on one host. \
Ext4, XFS, Btrfs, tmpfs, F2FS and bcachefs can hold the queue. Every other filesystem kind \
is refused. `FASTGATE_HOME` does not move the machine queue.",
    next: Some("fastgate queue --help"),
};

pub const QUEUE_LOCATION: Code = Code {
    id: "FG8023",
    exit: ExitClass::CouldNotRun,
    title: "the user's queue folder could not be located",
    explain: "The machine queue lives in `.fastgate-queue/` under the account's home from the \
system password database. That home could not be resolved, or an isolated test queue has no usable \
`XDG_RUNTIME_DIR`. Check the path named in the message.",
    next: Some("fastgate queue --help"),
};

pub const FLOOR_BROKEN: Code = Code {
    id: "FG8024",
    exit: ExitClass::CouldNotRun,
    title: "the run was stopped for memory",
    explain: "Fastgate reads available memory while work runs and stops its newest owned run when \
the machine crosses the strictest live hard floor, or the reading is lost. It checks memory again \
after that run has stopped before choosing another. A cap hit in the run's slice or launcher scope \
can also make its verdict unjudged, even if the wrapper exits zero. The message names the reason. \
`fastgate queue` shows the machine's memory now.",
    next: Some("fastgate queue"),
};

pub const WEIGHT_REFUSED: Code = Code {
    id: "FG8025",
    exit: ExitClass::CouldNotRun,
    title: "systemd did not take the run's CPU weight",
    explain: "fastgate gives each run's slice a CPU weight before the run starts, so on a busy CPU \
an edit run goes first and a suite yields to it and to work outside fastgate. systemd refused it \
here, so the run went ahead sharing the CPU evenly with everything beside it. The run's own result \
holds. `systemctl --user status` shows whether the user manager works.",
    next: Some("fastgate queue"),
};

pub const SHARE_CLAMPED: Code = Code {
    id: "FG8026",
    exit: ExitClass::Usage,
    title: "the configured share was clamped",
    explain: "The project share can only reduce the machine's budget. A checkout's local share can only reduce its project ceiling. Values above either limit use the enclosing limit.",
    next: Some("fastgate help config-files"),
};

pub const CAP_HIT_WITH_FAILURE: Code = Code {
    id: "FG8027",
    exit: ExitClass::Failed,
    title: "a failed job hit its own memory cap",
    explain: "The job recorded a cap hit, reached the limit, and reported ENOMEM. These \
observations cannot tell whether the cap caused the failure. The failure stands. To check the \
cap, rerun with a larger grant using `fastgate queue exec --memory`.",
    next: Some("fastgate queue exec --help"),
};

pub const COMPILER_LOAN_BOOKKEEPING: Code = Code {
    id: "FG8028",
    exit: ExitClass::CouldNotRun,
    title: "a compiler CPU loan could not be confirmed",
    explain: "A nested TypeScript check can borrow spare CPU through the queue. When the optional \
loan cannot be authorized, the check uses its base grant. When a return cannot be confirmed, the \
queue can keep the extra lanes charged until the owning lease ends. This warning preserves the \
check's own result.",
    next: Some("fastgate queue"),
};

pub const NESTED_PROJECT_MISMATCH: Code = Code {
    id: "FG8029",
    exit: ExitClass::Usage,
    title: "a nested run belongs to a different project",
    explain: "A nested run can only use a lease charged to its own project. Use the same project \
config for both runs, or remove a conflicting explicit `project.id` so both can derive the ID \
from the same Git repository.",
    next: Some("fastgate help config-files"),
};

pub const SPECULATION_UNAVAILABLE: Code = Code {
    id: "FG8030",
    exit: ExitClass::CouldNotRun,
    title: "the speculative lane is unavailable",
    explain: "Speculative work needs its own user systemd scope and at least eight usable threads \
and 16 GiB of memory. The cause names the scope requirement or the limit that must change before \
fastgate can admit speculative work. Foreground work freeing its grant does not change this limit.",
    next: Some("fastgate queue"),
};

pub const ADMISSION_EXPIRED: Code = Code {
    id: "FG8031",
    exit: ExitClass::CouldNotRun,
    title: "the queue admission deadline expired",
    explain: "Fastgate reached its admission deadline before granting the request. No command \
was launched. The cause includes the last known reason for waiting when one was recorded.",
    next: Some("fastgate queue"),
};

pub const QUEUE_CUTOVER_BUSY: Code = Code {
    id: "FG8032",
    exit: ExitClass::CouldNotRun,
    title: "a live lease is blocking queue activation",
    explain: "The queue needs to activate a newer ledger before admitting work. A live lease still +holds the previous ledger, so activation must wait until that lease retires.",
    next: Some("fastgate queue"),
};

pub const MEMORY_THROTTLED: Code = Code {
    id: "FG8033",
    exit: ExitClass::CouldNotRun,
    title: "the completed job hit its memory cap",
    explain: "The retired job proved completion with its own report despite hard-limit events. The cap is retained as a lower bound for funding. The observed peak cannot size the next run.",
    next: Some("fastgate queue"),
};

pub const FOREGROUND_PREEMPTED: Code = Code {
    id: "FG8034",
    exit: ExitClass::CouldNotRun,
    title: "foreground work preempted the speculative run",
    explain: "Foreground admission cancelled this exact speculative request before it could complete. The verdict remains unknown, and the caller can reschedule the same work.",
    next: Some("fastgate queue"),
};

pub const ALL: &[&Code] = &[
    &MACHINE_UNREADABLE,
    &QUEUE_IO,
    &UNREADABLE_ENTRY,
    &WOULD_WAIT,
    &CANCELLED,
    &NEVER_FITS,
    &NO_SUCH_RUN,
    &BAD_RUN_ID,
    &ALREADY_RUNNING,
    &COMMAND_FAILED,
    &COMMAND_NOT_RUN,
    &NOT_MEASURED,
    &BAD_AMOUNT,
    &NO_BUDGET,
    &SIGNAL_FAILED,
    &RUN_IN_QUEUE,
    &BAD_POOL,
    &BAD_ASK,
    &ASKS_MORE,
    &LEFT_BEHIND,
    &ESTIMATE_ABOVE,
    &NETWORK_FS,
    &QUEUE_LOCATION,
    &FLOOR_BROKEN,
    &WEIGHT_REFUSED,
    &SHARE_CLAMPED,
    &CAP_HIT_WITH_FAILURE,
    &COMPILER_LOAN_BOOKKEEPING,
    &NESTED_PROJECT_MISMATCH,
    &SPECULATION_UNAVAILABLE,
    &ADMISSION_EXPIRED,
    &QUEUE_CUTOVER_BUSY,
    &MEMORY_THROTTLED,
    &FOREGROUND_PREEMPTED,
];
