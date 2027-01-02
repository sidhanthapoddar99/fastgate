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
    explain: "The queue keeps its state in files under the account's `.fastgate/queue/`: one lease \
per running run and one ticket per waiting run; and the peaks runs measured under \
`queue/` in fastgate's home, the same folder when the home is the default one. One of them could not be created, locked, \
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
machine minus what `reserve` in `~/.fastgate/fastgate.yaml` keeps free. It would wait forever, so \
it does not wait at all. For `fastgate queue exec`, ask for less with a smaller `--threads` or \
`--memory`. For a test target, give its services less memory with `resources.container-memory` \
there, or a lower `min` of `copies` in the file of the services. A smaller `reserve` lets every \
run have more.",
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
command and the reason. A worker that could not send one complete report also stops the run. \
Run the named check alone and inspect its log with `fastgate last`. A project with tests \
but no automatic group needs a group that runs without being asked.",
    next: Some("fastgate queue"),
};

pub const NOT_MEASURED: Code = Code {
    id: "FG8012",
    exit: ExitClass::CouldNotRun,
    title: "the run's memory was not measured",
    explain: "fastgate measures a run's peak memory and CPU time in a cgroup scope of its own, \
which the user's systemd makes. No scope could be made here, often because no user systemd \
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
    next: Some("fastgate config schema --home"),
};

pub const NO_BUDGET: Code = Code {
    id: "FG8014",
    exit: ExitClass::Usage,
    title: "the reserve leaves fastgate nothing to run with",
    explain: "`reserve` in `~/.fastgate/fastgate.yaml` keeps so much of the machine free that no \
thread or no memory is left for fastgate's own runs, or gives the whole budget to the edit lane, \
so some run would wait forever. Lower `reserve.cpu` or `reserve.memory`. A percentage always \
leaves fastgate one thread and suites one thread; a count is taken as written. `fastgate queue` \
shows the machine's size and the budget the reserve leaves.",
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
give the enclosing run more. Named slots the enclosing run does not hold are claimed for it in the \
queue instead.",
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
    explain: "The run's default hard cap is above fastgate's budget, the limit of `--max-memory`, or a \
cgroup limit. The cap is lowered to what those limits allow. Ordinary suites wait to run alone at \
the lower cap. Whole runs and edit runs keep their requested sharing policy. Free memory under those \
limits can change how long the run waits. This is a warning.",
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
    explain: "The machine queue lives in `.fastgate/queue/` under the account's home from the \
system password database, whatever home a run uses. That home could not be resolved, `.fastgate` \
there is not a folder of this user on a local disk, or an isolated test queue has no usable \
`XDG_RUNTIME_DIR`, or `FASTGATE_PRIVATE_QUEUE` is set for a build that has no private queue. Check \
the path or the variable named in the message.",
    next: Some("fastgate queue --help"),
};

pub const FLOOR_BROKEN: Code = Code {
    id: "FG8024",
    exit: ExitClass::CouldNotRun,
    title: "the run was stopped for memory",
    explain: "Fastgate reads available memory while work runs and stops its newest owned run when \
the machine crosses the strictest live hard floor, or the reading is lost. It checks memory again \
after that run has stopped before choosing another. A run also has no verdict when the kernel could \
not make room for a program under the run's own limit, or killed one, even if the command exits \
zero. The message names the reason. \
`fastgate queue` shows the machine's memory now.",
    next: Some("fastgate queue"),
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

pub const NESTED_PROJECT_MISMATCH: Code = Code {
    id: "FG8029",
    exit: ExitClass::Usage,
    title: "a nested run belongs to a different project",
    explain: "A nested run can only use a lease charged to its own project. Use the same project \
config for both runs, or remove a conflicting explicit `general.id` so both can derive the ID \
from the same Git repository.",
    next: Some("fastgate help config-files"),
};

pub const MEMORY_BUDGET_KILLED: Code = Code {
    id: "FG8032",
    exit: ExitClass::CouldNotRun,
    title: "fastgate killed the run at its memory budget",
    explain: "Where no kernel caps the run's memory, fastgate samples the memory its processes use \
and kills the largest target once the total passes the run's budget. The message names the \
footprint it sampled and the budget it held. The run has no verdict. Run it again: the next run of \
the same targets asks for more, or gets fewer threads when there is no more to have. A smaller \
`reserve.memory` in `~/.fastgate/fastgate.yaml` lets a run have more. A command of `fastgate queue \
exec` gets what `--memory` says.",
    next: Some("fastgate queue"),
};

pub const MEMORY_LIMIT_REACHED: Code = Code {
    id: "FG8035",
    exit: ExitClass::CouldNotRun,
    title: "the run reached its memory limit",
    explain: "The files a build reads and writes stay in memory until something needs the room, so \
a large build fills the run's limit, and the kernel makes room by dropping files. That can slow \
the run down, and the result holds, so its pass is stored for reuse. A pass is kept out only when \
the kernel ran out of memory under the limit or killed a process for it. In rare cases the kernel \
refuses a program one large block instead, and only the program sees that error. When a test can \
skip itself after an error, read the run's log.",
    next: Some("fastgate queue"),
};

pub const DISK_LOW: Code = Code {
    id: "FG8036",
    exit: ExitClass::CouldNotRun,
    title: "a disk fell below its floor while the run worked",
    explain: "fastgate starts no new run while a disk that it writes to has less free space than \
`reserve.disk-floor` in `~/.fastgate/fastgate.yaml`. A run that has its share goes on, because its \
wait would free nothing. The message names the disk, what was free when it first fell below the \
floor, and the floor. The result holds. If a tool then says that no space is left, the disk is \
full: free some space and run again.",
    next: Some("fastgate doctor"),
};

pub const DISK_FULL: Code = Code {
    id: "FG8037",
    exit: ExitClass::CouldNotRun,
    title: "a command was not started, because a disk is full",
    explain: "A run that has its share goes on below `reserve.disk-floor`, but it starts no \
further command on a disk with less free space than 1% of it or 512 MiB, whichever is less. The \
command would run out of space, which looks like a fault of the code it checks. The message names \
the disk and what is free. Nothing is known about what did not start: free some space and run \
again. A lower `disk-floor` lowers this limit too, and `0` turns it off.",
    next: Some("fastgate doctor"),
};

pub const ASKED_ONCE_MORE: Code = Code {
    id: "FG8038",
    exit: ExitClass::CouldNotRun,
    title: "the command was stopped for memory and ran once more",
    explain: "When suites share memory at admission, a run stopped at its smaller limit asks once \
more for at least its original offer. A run stopped at its own memory limit asks for at \
least twice what it had and at most what its limits allow, and runs again. When it had about all \
that its limits allow, it runs again on half of its threads instead, so it does less at once. The \
message says which. The retry reuses verified passes, including finished checks whose shared \
services were returned cleanly. A check runs again if the service reported a memory kill, its end \
could not be verified or the inputs changed. The next run of the same tests does the same \
from the start. One that is stopped a second time ends with exit 3. Nothing runs again when a test \
had failed before the stop, because a second try could hide the failure: a run of several kinds of \
check ends red and names the test, and a run of tests alone ends with exit 3. Nor does a run inside another one, because it has its limit \
from there.",
    next: Some("fastgate queue"),
};

pub const FEWER_THREADS: Code = Code {
    id: "FG8039",
    exit: ExitClass::CouldNotRun,
    title: "the run gets fewer threads, because an earlier one was stopped for memory",
    explain: "An earlier run of the same targets was stopped at its memory limit, and it had about \
all the memory that its limits allow. More was not to be had, so the next run gets half the \
threads. What each thread of that run used then says how many threads the memory holds, with a \
quarter to spare, so the number grows again by itself as far as the memory goes. More memory \
brings all threads back: a smaller `reserve.memory` in `~/.fastgate/fastgate.yaml`, or tests that \
use less.",
    next: Some("fastgate queue"),
};

pub const LEFT_FOR_ANOTHER_HOME: Code = Code {
    id: "FG8040",
    exit: ExitClass::CouldNotRun,
    title: "a run left a service that belongs to another fastgate home",
    explain: "Something in the run started a service with another `FASTGATE_HOME`, such as a test \
that calls fastgate itself, and the service was still there when the run ended. Only the home that \
started a service can check it and end it, so this run did not touch it. Its memory stays charged, \
so other runs have that much less until it is gone. `fastgate resources status` names each such \
service with its home and the command that ends it.",
    next: Some("fastgate resources status"),
};

pub const DISK_TOO_LOW: Code = Code {
    id: "FG8041",
    exit: ExitClass::CouldNotRun,
    title: "the run was not started, because a disk has too little free space",
    explain: "fastgate starts no new run while a disk that it writes to has less free space than \
`reserve.disk-floor` in `~/.fastgate/fastgate.yaml`. Without that setting it is 5% of the disk, and \
never more than 40 GiB. Before a run stops here, fastgate removes its builds \
that nobody needs, and then those that were unused longest. It does not wait, because a wait would \
free nothing. The message names each disk, what is free, the floor, and what takes the most there \
as far as fastgate knows. Free some space and run again.",
    next: Some("fastgate doctor"),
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
    &COMMAND_FAILED,
    &COMMAND_NOT_RUN,
    &NOT_MEASURED,
    &BAD_AMOUNT,
    &NO_BUDGET,
    &SIGNAL_FAILED,
    &RUN_IN_QUEUE,
    &BAD_ASK,
    &ASKS_MORE,
    &LEFT_BEHIND,
    &ESTIMATE_ABOVE,
    &NETWORK_FS,
    &QUEUE_LOCATION,
    &FLOOR_BROKEN,
    &CAP_HIT_WITH_FAILURE,
    &NESTED_PROJECT_MISMATCH,
    &MEMORY_BUDGET_KILLED,
    &MEMORY_LIMIT_REACHED,
    &DISK_LOW,
    &DISK_FULL,
    &ASKED_ONCE_MORE,
    &FEWER_THREADS,
    &LEFT_FOR_ANOTHER_HOME,
    &DISK_TOO_LOW,
];
