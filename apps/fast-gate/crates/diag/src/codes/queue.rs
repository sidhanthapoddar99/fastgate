//! Codes for the machine queue: the reserve, leases and `fast-gate queue`, `FG8000` to `FG8999`.
//! Add each new code to `ALL`.

use crate::{Code, ExitClass};

pub const MACHINE_UNREADABLE: Code = Code {
    id: "FG8001",
    exit: ExitClass::CouldNotRun,
    title: "the machine's free memory or CPU could not be read",
    explain: "Before a run starts, fast-gate reads how much memory and CPU the machine has free, from \
`/proc/meminfo`, `/proc/loadavg`, the pressure files under `/proc/pressure` and the cgroup limits \
above this process. One of them could not be read or holds something fast-gate does not understand, \
so it cannot tell whether the run fits beside everything else, and it does not start the run. The \
message names the file. On a system without `/proc`, such as macOS, the queue is not supported yet.",
    next: Some("fast-gate queue --help"),
};

pub const QUEUE_IO: Code = Code {
    id: "FG8002",
    exit: ExitClass::CouldNotRun,
    title: "the queue's files could not be read or written",
    explain: "The queue keeps its state in files under `$XDG_RUNTIME_DIR/fastgate/queue/`: one lease \
per running run, one ticket per waiting run, and the holds; and the peaks runs measured under \
`queue/` in fast-gate's home. One of them could not be created, locked, \
read or moved. The message names the path and the operating system's reason, such as a full disk or \
a missing permission. Nothing was started.",
    next: Some("fast-gate home status"),
};

pub const UNREADABLE_ENTRY: Code = Code {
    id: "FG8003",
    exit: ExitClass::CouldNotRun,
    title: "a live lease or ticket cannot be read",
    explain: "A run that is still alive holds a lease or a ticket file this fast-gate cannot read, so \
it cannot know how much of the machine that run holds, and it admits nothing rather than guess. A \
queue file only ever gains fields, so this means the file is damaged, or a fast-gate that broke the \
format wrote it. The message names the file. Waiting runs wait on it rather than guess, and \
`fast-gate queue` lists it. When its run ends, the file is set aside on its own; `fast-gate queue \
cancel` with the run's ID ends its command now.",
    next: Some("fast-gate queue"),
};

pub const WOULD_WAIT: Code = Code {
    id: "FG8004",
    exit: ExitClass::CouldNotRun,
    title: "the run would wait, and --no-wait was given",
    explain: "The machine has no room for the run now: other runs hold its share, or free memory is \
below the floor. With `--no-wait` the run does not wait in the queue; it exits 3 and says what it \
waits for and its place. Run it again later, or without `--no-wait` to wait for its turn. \
`fast-gate queue` shows what runs and what waits.",
    next: Some("fast-gate queue"),
};

pub const CANCELLED: Code = Code {
    id: "FG8005",
    exit: ExitClass::CouldNotRun,
    title: "the run was cancelled",
    explain: "`fast-gate queue cancel` named this run, or its project. A waiting run left the queue \
without running anything; a running run's whole tree was sent SIGTERM, and SIGKILL a few seconds \
later, or its command never started when the cancel came first. Nothing it would have checked is known.",
    next: Some("fast-gate queue"),
};

pub const NEVER_FITS: Code = Code {
    id: "FG8006",
    exit: ExitClass::Usage,
    title: "the run asks for more than fast-gate may ever use",
    explain: "The run asks for more threads, memory or slots than fast-gate's whole budget: the \
machine minus the reserve that `[reserve]` in the global config keeps free, and for a project \
with `[share]` its own cap. It would wait forever, so it does not wait at all. Ask for less, with \
fewer threads or a smaller `--memory`, or lower the reserve or raise the project's share.",
    next: Some("fast-gate queue"),
};

pub const NO_SUCH_RUN: Code = Code {
    id: "FG8007",
    exit: ExitClass::Usage,
    title: "no run in the queue has this ID",
    explain: "`fast-gate queue why`, `hold`, `release` and `cancel` take the ID of a run that waits or \
runs now, as `fast-gate queue` lists it, or `--project` with a project ID. No run in the queue has \
this ID: it may have finished already.",
    next: Some("fast-gate queue"),
};

pub const BAD_RUN_ID: Code = Code {
    id: "FG8008",
    exit: ExitClass::Usage,
    title: "a run ID is not valid",
    explain: "A run ID names the run's files in the queue, so it is 1 to 64 ASCII letters, digits, \
`-`, `_` and `.`, and starts with a letter or a digit.",
    next: Some("fast-gate queue"),
};

pub const ALREADY_RUNNING: Code = Code {
    id: "FG8009",
    exit: ExitClass::Usage,
    title: "a running run cannot be held",
    explain: "A hold keeps a waiting run from starting. This run already holds its lease and runs, \
and fast-gate never pauses work it has started. Use `fast-gate queue cancel` with its ID to end it.",
    next: Some("fast-gate queue"),
};

pub const COMMAND_FAILED: Code = Code {
    id: "FG8010",
    exit: ExitClass::Failed,
    title: "the command under the lease failed",
    explain: "`fast-gate queue exec` ran the command once its lease was granted, and the command \
exited with a code other than 0. Its own output says why. The lease was held until every process \
the command started had exited.",
    next: Some("fast-gate queue"),
};

pub const COMMAND_NOT_RUN: Code = Code {
    id: "FG8011",
    exit: ExitClass::CouldNotRun,
    title: "the command under the lease could not run to its end",
    explain: "`fast-gate queue exec` was granted its lease, but the command could not be started, or \
a signal ended it before it exited on its own, so nothing it checks is known. The message names the \
command and the reason.",
    next: Some("fast-gate queue"),
};

pub const NOT_MEASURED: Code = Code {
    id: "FG8012",
    exit: ExitClass::CouldNotRun,
    title: "the run's memory was not measured",
    explain: "fast-gate measures a run's peak memory and CPU time in a cgroup scope of its own, made \
with `systemd-run --user --scope`. No scope could be made here, often because no user systemd \
runs, so the run went ahead unmeasured: its estimate for next time is not corrected, and while it \
runs the queue counts its full grant. This is a warning; the run's result stands.",
    next: Some("fast-gate queue"),
};

pub const BAD_AMOUNT: Code = Code {
    id: "FG8013",
    exit: ExitClass::Usage,
    title: "a share of the machine is not written as one",
    explain: "A thread count is a whole number, such as `8`, or a percentage of the machine, such as \
`25%`. A memory size is a number with a unit, `KiB`, `MiB`, `GiB` or `TiB`, such as `16GiB` or \
`1.5GiB`, or a percentage, such as `20%`. A percentage is a whole number from 0 to 100. The \
message names the key and what is wrong with the value.",
    next: Some("fast-gate config schema --global"),
};

pub const NO_BUDGET: Code = Code {
    id: "FG8014",
    exit: ExitClass::Usage,
    title: "the reserve leaves fast-gate nothing to run with",
    explain: "`[reserve]` in the global config keeps so much of the machine free that no thread or no \
memory is left for fast-gate's own runs, or gives the whole budget to the edit lane, so some run \
would wait forever. Lower `reserve.cpu`, `reserve.memory` or `reserve.edit-lane`. A percentage \
always leaves fast-gate one thread and suites one thread; a count is taken as written. `fast-gate \
queue` shows the machine's size and the budget the reserve leaves.",
    next: Some("fast-gate queue"),
};

pub const SIGNAL_FAILED: Code = Code {
    id: "FG8015",
    exit: ExitClass::CouldNotRun,
    title: "a cancelled run's processes could not be stopped",
    explain: "`fast-gate queue cancel` marks the run cancelled, then sends SIGTERM to every process \
in the run's slice, or without systemd to the run's launcher, which ends its process group. Where \
the run is, or one of its processes, could not be reached: its launch record could not be read, a \
process could not be signalled, or its launcher is gone while its group is not. The message says \
which. The run's launcher still ends the run when it reads the mark, and the lease stays held for \
as long as anything of the run is left.",
    next: Some("fast-gate queue"),
};

pub const RUN_IN_QUEUE: Code = Code {
    id: "FG8016",
    exit: ExitClass::Usage,
    title: "a run with this ID is already in the queue",
    explain: "Each run in the queue has its own ID, because its ticket and lease files are named by \
it. A run with this ID already waits or runs. Leave `--run` out to get a new ID, or wait until that \
run ends.",
    next: Some("fast-gate queue"),
};

pub const BAD_POOL: Code = Code {
    id: "FG8017",
    exit: ExitClass::Usage,
    title: "a connection pool's name or count is malformed",
    explain: "A run claims database connections from a pool named by its server's identity, which \
must be letters, digits and `._:-`, because the grant is listed in `FASTGATE_LEASE_SLOTS` as \
`name=count` joined by commas. A run claims at least one connection per thread.",
    next: Some("fast-gate queue"),
};

pub const BAD_ASK: Code = Code {
    id: "FG8018",
    exit: ExitClass::Usage,
    title: "a run's ask is malformed",
    explain: "A run asks for a range of threads and an amount of memory. The least it takes must be \
at least one thread and no more than the most, and its memory must be above zero. The message names \
what is wrong. Nothing was started.",
    next: Some("fast-gate queue exec --help"),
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
    next: Some("fast-gate queue"),
};

pub const LEFT_BEHIND: Code = Code {
    id: "FG8020",
    exit: ExitClass::Failed,
    title: "the command left processes running, and they were stopped",
    explain: "A run's command runs in a systemd slice of its own, and the run's lease lasts while \
the slice holds a process. When the command exited, processes it started were still running a few \
seconds later, so fast-gate stopped the slice, which ended them. A server or build daemon meant to \
outlive one run belongs in fast-gate's shared slice, where no run's end stops it. This is a warning; \
the run's result stands.",
    next: Some("fast-gate queue exec --help"),
};

pub const ESTIMATE_ABOVE: Code = Code {
    id: "FG8021",
    exit: ExitClass::Failed,
    title: "a run's memory estimate is above the most it could be granted",
    explain: "A run's memory ask came from what its target's recent runs measured, and that \
estimate is more than fast-gate could ever grant it here: its budget, its project's share, or a \
cgroup above it. Refusing would lock the target out for good, because no new run could replace the \
measurement, so the ask was lowered to that most. The run waits until it can run alone with it. This \
is a warning; if the run then runs out of memory, give fast-gate more of the machine in the global \
config, or the target less to do.",
    next: Some("fast-gate queue"),
};

pub const NETWORK_FS: Code = Code {
    id: "FG8022",
    exit: ExitClass::CouldNotRun,
    title: "the queue is on a network filesystem",
    explain: "The queue keeps every run's lease as a locked file, and a network filesystem such as \
NFS or SMB does not keep those locks the way the queue needs: a lock may not pass to a run's \
processes, and two machines would each see their own. Put fast-gate's home on a local disk, with \
`FASTGATE_HOME`. One home is one queue, so every run on the machine must use the same home.",
    next: Some("fast-gate queue --help"),
};

pub const NO_RUNTIME_DIR: Code = Code {
    id: "FG8023",
    exit: ExitClass::CouldNotRun,
    title: "the user's runtime folder is not set or cannot be used",
    explain: "There is one machine queue per user, whatever fast-gate home a run uses, so two homes \
can never each grant the same memory. Its live state, the leases, the tickets and the admission \
lock, lives in `$XDG_RUNTIME_DIR/fastgate/queue/`, which the login session sets, usually to \
`/run/user/<uid>`. `XDG_RUNTIME_DIR` is not set, is not an absolute path, or names a folder that is \
missing or not this user's own, or is not the folder the login manager made for the user, \
`/run/user/<uid>`, when there is one: a second runtime folder would hold a second queue. Run from a \
login session, or set `XDG_RUNTIME_DIR` to this user's runtime folder. `FASTGATE_PRIVATE_QUEUE=1` \
keeps a queue apart under the folder given, on purpose, as a test does.",
    next: Some("fast-gate queue --help"),
};

pub const FLOOR_BROKEN: Code = Code {
    id: "FG8024",
    exit: ExitClass::CouldNotRun,
    title: "the run was stopped, because the machine's memory fell below the floor",
    explain: "While a run's command works, fast-gate reads the machine's available memory, and ends \
the command when it falls below `reserve.memory-floor` in the global config, the strictest floor of \
the runs going, or when it cannot be read: the machine is close to running out of memory, and an \
out-of-memory kill would take work outside fast-gate with it. The command's whole tree got SIGTERM \
from its launcher, then SIGKILL a few seconds later, whether or not the program that started it \
was still there. Nothing it would have checked is known. The message says \
what was read. `fast-gate queue` shows the machine's memory now.",
    next: Some("fast-gate queue"),
};

pub const WEIGHT_REFUSED: Code = Code {
    id: "FG8025",
    exit: ExitClass::CouldNotRun,
    title: "systemd did not take the run's CPU weight",
    explain: "fast-gate gives each run's slice a CPU weight before the run starts, so on a busy CPU \
an edit run goes first and a suite yields to it and to work outside fast-gate. systemd refused it \
here, so the run went ahead sharing the CPU evenly with everything beside it. The run's own result \
holds. `systemctl --user status` shows whether the user manager works.",
    next: Some("fast-gate queue"),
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
    &NO_RUNTIME_DIR,
    &FLOOR_BROKEN,
    &WEIGHT_REFUSED,
];
