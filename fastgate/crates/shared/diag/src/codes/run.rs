//! Codes for the run area: `FG6000` to `FG6999`. Add each new code to `ALL`.
//!
//! `FG600x` are config errors in the runner keys, which exit 2. `FG601x` are checks that ran and
//! failed, which exit 1. `FG602x` are checks that could not run or could not be judged, which exit
//! 3, because nothing is known about them. `FG604x` are faults in a tool's own config.

use crate::{Code, ExitClass};

pub const UNKNOWN_STEP: Code = Code {
    id: "FG6001",
    exit: ExitClass::Usage,
    title: "a target needs a recipe that is not there",
    explain: "Each name in `recipes` must be a file `.fastgate/recipes/<name>.yaml`. A recipe runs \
once per run, before the first target that needs it, so a name that refers to nothing would let \
the target run without what it reads. Write the recipe, or remove the name.",
    next: Some("fastgate config explain recipes"),
};

pub const FOREIGN_KEY: Code = Code {
    id: "FG6002",
    exit: ExitClass::Usage,
    title: "a key is set that this target's runner does not read",
    explain: "Some keys belong to one language: `packages`, `features` and `programs` to Rust, \
`project` to C#, `files` to the languages whose tests are files. A key that the target's runner \
does not read would do nothing without a word, so it is an error. Remove it, or change the \
`language`.",
    next: Some("fastgate config schema --boundary"),
};

pub const CASE_FAILED: Code = Code {
    id: "FG6010",
    exit: ExitClass::Failed,
    title: "a test case failed",
    explain: "The case ran and its test reported a failure, or its process ended with a failing status. \
The output names the case, its first lines of output and the command that reruns it alone; the full \
output is in the target's log.",
    next: Some("fastgate last"),
};

pub const OVER_BUDGET: Code = Code {
    id: "FG6011",
    exit: ExitClass::Warning,
    title: "a test passed over its `case-limit`",
    explain: "A warning. The test passed and its pass can be reused. Its elapsed time or the \
upper bound reported for it exceeded `case-limit`. Check its usual time before raising the limit. \
A runner with an individual case timeout still stops a hanging test at three times the limit \
or the remaining time of the check, whichever comes first.",
    next: Some("fastgate times --slowest 10"),
};

pub const TARGET_FAILED: Code = Code {
    id: "FG6012",
    exit: ExitClass::Failed,
    title: "a target's command failed",
    explain: "The target's command exited with a failing status, or its build failed. The target's log \
holds the whole output.",
    next: Some("fastgate config show"),
};

pub const NO_TESTS: Code = Code {
    id: "FG6013",
    exit: ExitClass::Failed,
    title: "a target found no test cases",
    explain: "A complete suite can report that it has no tests yet. A selection that runs no case \
still fails. Check the target's `packages`, `files`, `only` or `except`.",
    next: Some("fastgate config show"),
};

pub const NOT_RUN: Code = Code {
    id: "FG6020",
    exit: ExitClass::CouldNotRun,
    title: "a selected case has no result",
    explain: "The run selected the case from the runner's own list, but the runner's report holds no \
result for it. A run that covered fewer cases than it selected cannot pass, because a green run that \
covers the wrong cases looks like any other green run.",
    next: Some("fastgate last"),
};

pub const NO_REPORT: Code = Code {
    id: "FG6021",
    exit: ExitClass::CouldNotRun,
    title: "the runner wrote no report, or an unreadable one",
    explain: "fastgate reads each runner's report from a path it gives the runner for this run alone. \
The report is missing, or it does not parse, so no case can be judged. The target's log holds the \
runner's own output.",
    next: Some("fastgate check"),
};

pub const EXIT_DISAGREES: Code = Code {
    id: "FG6022",
    exit: ExitClass::CouldNotRun,
    title: "the runner failed but its report says every case passed",
    explain: "The runner exited with a failing status while every case in its report passed. Something \
failed outside the cases, such as a crash after the report or a leaked process, so the run cannot be \
judged a pass.",
    next: Some("fastgate last"),
};

pub const UNJUDGED: Code = Code {
    id: "FG6023",
    exit: ExitClass::CouldNotRun,
    title: "a case took longer than its `case-limit` on an over-full machine",
    explain: "The case's own time was over its `case-limit`, but the machine was over-full while \
it ran, so the load, not the test, may be slow. The case is neither passed nor failed. Run it \
again when the machine is quieter.",
    next: Some("fastgate times --slowest 10"),
};

pub const CANNOT_START: Code = Code {
    id: "FG6024",
    exit: ExitClass::CouldNotRun,
    title: "a runner's program could not be started",
    explain: "fastgate could not start the target's program, its `wrap` prefix, or the runner's tool, \
named by the target's command or toolchain, or could not set up what the target needs to run. The cause \
says which. Install a tool that is missing. Run again when the machine or systemd was too slow to answer.",
    next: Some("fastgate last"),
};

pub const STEP_FAILED: Code = Code {
    id: "FG6025",
    exit: ExitClass::CouldNotRun,
    title: "a recipe failed, so the targets that need it did not run",
    explain: "A recipe ended with a failing status. The targets that need it read what it makes, \
so they were not run, and nothing is known about them. The recipe's log holds its output.",
    next: Some("fastgate config show"),
};

pub const NOTHING_TO_CHECK: Code = Code {
    id: "FG6026",
    exit: ExitClass::CouldNotRun,
    title: "no check was selected, so nothing was checked",
    explain: "The changes or the filter left no check that this command takes, although files changed or \
checks are there. A run that checked nothing cannot pass. `fastgate plan` shows what the changes reach. \
Check the whole project with `fastgate run`, or name a check.",
    next: Some("fastgate run"),
};

pub const INTERRUPTED: Code = Code {
    id: "FG6027",
    exit: ExitClass::CouldNotRun,
    title: "the run stopped before every case ended",
    explain: "The run was stopped, or a target's process tree was killed at its time cap, before every \
selected case reported. The cases that ended keep their results; the rest are not run.",
    next: Some("fastgate home status"),
};

pub const UNKNOWN_TARGET: Code = Code {
    id: "FG6029",
    exit: ExitClass::Usage,
    title: "a named target is not in the config",
    explain: "`fastgate run <target>` takes target names from the project config. The message lists the \
closest names.",
    next: Some("fastgate plan"),
};

pub const FILTER_MATCHES_NOTHING: Code = Code {
    id: "FG6030",
    exit: ExitClass::Usage,
    title: "a name filter matches no test case",
    explain: "`--filter <text>` keeps the cases whose name holds the text. It matched none of the target's \
cases, at the grain its runner lists them, so the run would check nothing. The message lists the closest \
case names.",
    next: Some("fastgate times --slowest 50"),
};

pub const REPORT_DISAGREES: Code = Code {
    id: "FG6033",
    exit: ExitClass::CouldNotRun,
    title: "the report names a case twice, or a case that was not selected",
    explain: "Each selected case must have exactly one row in the runner's report. A row repeated, or a \
row for a case the inventory never selected, means two results claim one case or a result belongs to \
a case fastgate cannot place, so no verdict built on the report can be trusted.",
    next: Some("fastgate last"),
};

pub const NO_GUARD: Code = Code {
    id: "FG6031",
    exit: ExitClass::CouldNotRun,
    title: "the memory guard is required but cannot start here",
    explain: "fastgate runs every target's children in a systemd user scope of their own, with swap off \
and memory read from its cgroup, so a build cannot exhaust the machine. Here no user \
systemd runs, or its `busctl` is not on PATH, so no target ran. On a machine with no user systemd, such as a CI container, set \
`FASTGATE_GUARD=off`; children then run with no guard, and the output says so.",
    next: Some("fastgate help run"),
};

pub const BAD_GUARD: Code = Code {
    id: "FG6032",
    exit: ExitClass::Usage,
    title: "FASTGATE_GUARD has a value fastgate does not know",
    explain: "`FASTGATE_GUARD` takes `required`, the default, or `off`.",
    next: Some("fastgate help run"),
};

pub const SERIAL_PARTS: Code = Code {
    id: "FG6015",
    exit: ExitClass::CouldNotRun,
    title: "the selection uses the serial run",
    explain: "Targets and parts share one run when shared resources require it.",
    next: Some("fastgate config show"),
};

pub const FLAKY_CASE: Code = Code {
    id: "FG6016",
    exit: ExitClass::Failed,
    title: "a test case passed only after a retry",
    explain: "The runner reported a failed attempt before the pass. The case fails the run and cannot supply a cached pass.",
    next: Some("fastgate run"),
};

pub const SHARED_BUILD_CHANGED: Code = Code {
    id: "FG6034",
    exit: ExitClass::Failed,
    title: "inputs or compiler changed while the run was going",
    explain: "An input of a failed check changed or disappeared while it ran, or a check used a \
shared build whose inputs or compiler changed. The result can be for older code. No pass was \
stored for it. Run again to test the current code.",
    next: Some("fastgate run"),
};

pub const BUILDS_NOT_SHARED: Code = Code {
    id: "FG6035",
    exit: ExitClass::CouldNotRun,
    title: "the run built outside the project's build lanes",
    explain: "`share-builds: true` in `.fastgate/languages/rust.yaml` asks for a Cargo build \
folder that the project's checkouts take turns on. This run could not take one safely or in time, \
so it built in a folder of its own. Its result is right. Only the time that sharing saves is lost.",
    next: Some("fastgate config explain languages.rust.share-builds"),
};

pub const REUSED_PASS_MOVED: Code = Code {
    id: "FG6036",
    exit: ExitClass::CouldNotRun,
    title: "the files of a reused pass changed during the run",
    explain: "A target was answered from its last pass, and other targets of the same run then \
ran. The files the answered target depends on changed meanwhile, so its pass says nothing about \
the code as it is now, and it is deleted. When every other target passed, the run starts the \
target once at the end along with any cacheable target that kept no pass earlier; if all of them \
settle over a still tree, their results count and this is a warning. Otherwise the run ends here: \
run again, and the next run starts the target. When a run writes such a file each time, the \
target runs each time. Name the file or its folder in `.fastignore` if no test reads it, or give \
the target `reuse: false`.",
    next: Some("fastgate run"),
};

pub const STORED_PASS_WRONG: Code = Code {
    id: "FG6037",
    exit: ExitClass::CouldNotRun,
    title: "a stored pass did not hold",
    explain: "About one run in a hundred starts one target although its last pass still matches, \
to check that reuse can be trusted. This time the fresh run gave another result, and that result \
counts. Either the test is flaky, or it depends on something that fastgate does not watch: a \
service, the network, the time, or a file outside the project. fastgate deletes the target's \
stored passes. After a second time within 30 days the target reuses no pass for 30 days. Fix the \
test, or give the target `reuse: false`.",
    next: Some("fastgate run"),
};

pub const RUN_WRITES_INPUT: Code = Code {
    id: "FG6038",
    exit: ExitClass::CouldNotRun,
    title: "a run writes a file that its pass depends on",
    explain: "The target passed, and a file that Git ignores, and that was there when the target \
started, changed while it ran: the look after the run found it changed, or a program read it and \
it changed during the run. Such a file can decide a result, so the pass counts for this run and is \
not stored, and the next run starts the target again. Earlier passes stay. Most often the tests \
themselves write it, such as a log or a database. If the target is the only program that writes \
the file during its run, commit the `writes` line the message prints: it names every such file of \
the run at once, each by its path while they are few, and by a glob of a folder only where Git \
lists no other file in it, and the key takes any glob of files. When no test reads what an earlier \
run left there, name its folder in `.fastignore`. fastgate then reuses the pass while nothing else \
changes.",
    next: Some("fastgate help config-files"),
};

pub const RUN_LEAVES_INPUT: Code = Code {
    id: "FG6042",
    exit: ExitClass::Usage,
    title: "a run left ignored files that its next run counts",
    explain: "The target passed and its pass was stored, and files or empty folders that Git does \
not track and that the pass counts appeared while it ran, such as files a test generates in an \
ignored folder. A file that the `writes` of the target or of a recipe names stands as the run left \
it: when every new file is one of those, the pass is also stored for the files as the run left \
them, the next run reuses it, and this warning does not appear. A run of a part of the target or \
of a group's build stores no such pass, so it warns, and the run after the next reuses. Any other \
new file is new to the key, so the next run counts it, finds no matching pass and starts the \
target again; the warning names what that run will newly count. If no test reads what a run leaves \
there, name its folder in `.fastignore`; if the target writes it, declare it in `writes`.",
    next: Some("fastgate help config-files"),
};

pub const SKIP_MATCHES_NOTHING: Code = Code {
    id: "FG6039",
    exit: ExitClass::Usage,
    title: "an entry of the skip list matches no case",
    explain: "The run looked at every case of the target, and none has the ID that the entry in \
`.fastgate/skip.yaml` names. The test was renamed or removed, or the ID is not written as fastgate \
prints it. A test with a new name runs, so nothing is left out. Correct the entry or remove it. \
Until then the target's pass is not stored.",
    next: Some("fastgate help config-files"),
};

pub const OTHER_COMPILER: Code = Code {
    id: "FG6045",
    exit: ExitClass::Usage,
    title: "The shell chooses another Rust than the project pins",
    explain: "The project's toolchain file names one Rust release, and the shell chose another: \
the variable `RUSTUP_TOOLCHAIN` and a `rustup override` for the folder both beat the file for \
rustup, and the shims of a version manager such as mise set the variable themselves. fastgate runs \
the pinned release for the tests, the recipes and every other Cargo call, as Clippy and rustfmt \
always do, and the warning names both. To choose another release on purpose, write it in the \
project's config: `env: { RUSTUP_TOOLCHAIN: \"1.99.1\" }` in a boundary, or `keep: \
[RUSTUP_TOOLCHAIN]` below `checks.variables` in `.fastgate/fastgate.yaml`, which lets the shell \
choose for the whole project, as a CI matrix does. Where the pinned release cannot take its place, \
such as with `RUSTC` set in the shell, the message says which release the tests built with. It \
says that the Rust is not known when `rustc -vV` failed or gave no answer in time, as a version \
manager's shim can, and no rustup was found to start the pinned one: the result can then stand for \
another release. A target's `wrap` can choose a Rust too. The message says so when the words of \
the `wrap` name another release, and when the shell chose another one and the words name none, as \
with `mise exec --`. The warning never changes the exit code.",
    next: Some("rustup show active-toolchain"),
};

pub const PASS_NOT_WITHDRAWN: Code = Code {
    id: "FG6047",
    exit: ExitClass::CouldNotRun,
    title: "a failure could not end an older pass",
    explain: "The run graph could not confirm that the failure invalidated an earlier result. \
Check free space and permissions in fastgate's home. Until the graph can record the failure, an \
earlier result might still answer. Use --no-cache to check the target afresh. This warning does \
not change the exit code.",
    next: Some("fastgate run --no-cache"),
};

pub const MAKES_NOTHING: Code = Code {
    id: "FG6048",
    exit: ExitClass::Usage,
    title: "a recipe does not say which files it makes",
    explain: "A recipe makes files that a check reads, and `writes` names them. With them fastgate knows \
whether the files are still there as the recipe left them, and runs it again only when something it reads \
changed. Without `writes` the recipe runs each time a check needs it. Name its files in `writes`. A \
command that makes no files and only tells whether something is right is a check of the type `custom`. \
The warning never changes the exit code.",
    next: Some("fastgate check"),
};

pub const RECIPE_UNKEPT: Code = Code {
    id: "FG6049",
    exit: ExitClass::Failed,
    title: "what a recipe did could not be written down",
    explain: "After a recipe has run, fastgate writes down which files it read and made, with a line for \
each. This time that failed, and the message says why. The recipe's files are good, and the checks \
used them. But without the record nobody can tell later whether a changed file is one that the recipe \
reads, so it may run again for nothing. When the record is too large, the recipe reads or makes very \
many files: name fewer in its `reads` and `writes`, or leave some out with a `!` line. Any other \
reason comes from the disk that holds fastgate's home. The warning never changes the exit code.",
    next: Some("fastgate home status"),
};

pub const OPEN_HANDLES: Code = Code {
    id: "FG6050",
    exit: ExitClass::Warning,
    title: "Jest stayed open after its last test",
    explain: "Jest finished its report and warned that something still held the process open. \
After three more seconds fastgate asked Jest to exit with its own result. Close timers, servers \
and connections in test cleanup. Run Jest with --detectOpenHandles to find their owners.",
    next: Some("fastgate last"),
};

pub const PROGRAM_REPLACED: Code = Code {
    id: "FG6051",
    exit: ExitClass::Warning,
    title: "a test program changed after the build",
    explain: "Another build can replace a Rust test program while earlier cases are still running. \
The listed actions saw a different file at launch. The command keeps its test results and exit \
code. Run again to test the current code together.",
    next: Some("fastgate run"),
};

pub const EXTRA_CASES: Code = Code {
    id: "FG6052",
    exit: ExitClass::CouldNotRun,
    title: "a test passed only after extra tests ended",
    explain: "A second attempt can pass because the first changed a service. The group needs a \
fresh run without extra tests. Fastgate remembers that restriction for this group.",
    next: Some("fastgate run"),
};

pub const RECURRING_WRITES: Code = Code {
    id: "FG6923",
    exit: ExitClass::Warning,
    title: "a test group repeatedly wrote a large amount of data",
    explain: "Over seven days, at least three whole runs of one test group with the same outcome \
and counter wrote at least 1 GB in total. Either the median reached 250 MB or two readings exceeded \
the lightest positive reading by at least 100 MB. Passes compare with the lightest positive pass. \
Failures compare only with the median of at least three whole passes using that counter. The most \
that matching the baseline could save is the sum above it. Without a comparison the amount is \
the measured total. The counter includes builds and cannot identify files. Check fixture copies \
and failure dumps. Record traces only in a run that looks for a failure.",
    next: Some("fastgate analyze time --by target"),
};

pub const REBUILT_PROGRAMS: Code = Code {
    id: "FG6924",
    exit: ExitClass::Warning,
    title: "edits of one Rust package repeatedly rebuilt the packages that use it",
    explain: "In seven days at least five edits of one workspace package made Cargo build it and \
packages that use it again, and each edit wrote 1 GB or more on average. A build counts when \
nothing else had changed: the files of every package that it compiled are compared with those of \
the build before. The first build in a folder and builds that wrote an unknown amount do not \
count, so a Mac and Windows never show this. Move what changes often into a package of its own \
that few others use, and keep the part that many use small and steady. Tests that do not need the \
package can move to one that does not depend on it.",
    next: Some("fastgate improve"),
};

pub const INPUT_CHANGES: Code = Code {
    id: "FG6925",
    exit: ExitClass::Warning,
    title: "a check ran again after the same kind of input changed",
    explain: "In seven days, at least two measured passes of a whole test group or another check \
named the same single category of change. This can be the environment, tools, toolchain or \
settings. Only the first changed variable is recorded. Forced runs and changes during execution \
do not count. Compare launchers and tool versions across checkouts. Keep inputs that can affect \
the result. Check time may overlap other work, so the amount is an upper bound. Improve groups \
checks by project, input category and first variable. It names the three costliest checks. \
Groups below 30 seconds of check time appear only in JSON, which keeps every check.",
    next: Some("fastgate analyze reuse"),
};

pub const UNOPENED_INPUTS: Code = Code {
    id: "FG6926",
    exit: ExitClass::Warning,
    title: "a recipe repeatedly changed files the tests never opened",
    explain: "The recipe alone caused repeated reruns on outputs the check did not open. Check the proposed reads against every input the test needs. If the test lists the entire folder, have the recipe copy less. Change a needed file and verify the test still runs.",
    next: Some("fastgate analyze reuse"),
};

pub const NO_PASS_COUNTS: Code = Code {
    id: "FG6927",
    exit: ExitClass::Warning,
    title: "one thing keeps every pass of a check from counting",
    explain: "In seven days each of at least five whole runs of the check refused a pass for the \
same reason, and no run reused one. The time is what the check ran alone at the end of these runs, \
without its waits. `fastgate why` with the check's name shows the reason in full. A check that names \
`docker`, `podman` or `nerdctl` needs its images in `container-images`, or an empty list when every \
call is a fake. A command of its own needs `reads`. When the check must run every time, write \
`reuse: false`, which also ends this advice.",
    next: Some("fastgate improve"),
};

pub const RAM_BUDGET_UNUSED: Code = Code {
    id: "FG6928",
    exit: ExitClass::Warning,
    title: "Rust builds never used this computer's RAM cache",
    explain: "`ram.budget` in `~/.fastgate/fastgate.yaml` is above zero. In seven days at least \
five runs of one project built Rust tests and wrote 1 GB or more, and none kept compiler files in \
RAM. The advice has the reason that most of these runs recorded. RAM serves a build folder inside \
the checkout, also one that `target-dir` names. These keep a build on disk: a folder outside the \
checkout or behind a link that leaves it, `CARGO_TARGET_DIR` in the shell, `wrap`, \
`CARGO_BUILD_TARGET`, and a `build-dir`, `target` or `rustc-wrapper` in `.cargo/config.toml`. The \
first build always stays on disk, so a build folder that something deletes each time never leaves \
that stage. Write `budget: 0GiB` to do without RAM.",
    next: Some("fastgate improve"),
};

pub const RAM_BUDGET_UNSET: Code = Code {
    id: "FG6929",
    exit: ExitClass::Warning,
    title: "Rust builds write heavily and no RAM cache limit is set",
    explain: "In seven days at least five runs with Rust builds that RAM could serve wrote 10 GB \
or more, and `ram.budget` is not set in `~/.fastgate/fastgate.yaml`. Only the owner of the computer \
sets it. The advice offers a quarter of the memory and at least 8 GiB, and it is silent below 32 GB \
of memory. Any size that the owner sets counts, also there. RAM can take about half of what the builds write. That is an estimate from measured \
builds of one large workspace. Projects whose own settings keep their builds out of RAM do not \
count. Write `budget: 0GiB` to do without RAM, which also ends this advice.",
    next: Some("fastgate doctor"),
};

pub const BUILT_FOR_GIT: Code = Code {
    id: "FG6930",
    exit: ExitClass::Warning,
    title: "Cargo built a Rust package again only because it watches Git",
    explain: "In at least three runs of seven days Cargo built this package and those that use it \
again, and no file of the project had changed. A build script or a macro of the package told Cargo \
to watch a file of Git, mostly to put the commit ID into the program. Each commit changes \
`logs/HEAD`, `index` and the branch's file in `refs/heads`, and a switch of branch changes `HEAD`. \
`(missing)` means that nothing is at the path, as with `.git/HEAD` in a linked worktree, where \
`.git` is a file: Cargo then builds the package in every run. The builds took a minute or wrote \
1 GB together. Give test builds a fixed value, and the same one in every build that shares the \
folder, because Cargo builds again when it differs. Or keep the stamp in a small package that only \
the final program uses. A release build can still read the real commit.",
    next: Some("fastgate improve"),
};

pub const ALL: &[&Code] = &[
    &SERIAL_PARTS,
    &UNKNOWN_STEP,
    &FOREIGN_KEY,
    &CASE_FAILED,
    &FLAKY_CASE,
    &OVER_BUDGET,
    &TARGET_FAILED,
    &NO_TESTS,
    &NOT_RUN,
    &NO_REPORT,
    &EXIT_DISAGREES,
    &UNJUDGED,
    &CANNOT_START,
    &STEP_FAILED,
    &NOTHING_TO_CHECK,
    &INTERRUPTED,
    &UNKNOWN_TARGET,
    &FILTER_MATCHES_NOTHING,
    &REPORT_DISAGREES,
    &NO_GUARD,
    &BAD_GUARD,
    &SHARED_BUILD_CHANGED,
    &BUILDS_NOT_SHARED,
    &REUSED_PASS_MOVED,
    &STORED_PASS_WRONG,
    &RUN_WRITES_INPUT,
    &SKIP_MATCHES_NOTHING,
    &RUN_LEAVES_INPUT,
    &OTHER_COMPILER,
    &PASS_NOT_WITHDRAWN,
    &MAKES_NOTHING,
    &RECIPE_UNKEPT,
    &OPEN_HANDLES,
    &PROGRAM_REPLACED,
    &EXTRA_CASES,
    &RECURRING_WRITES,
    &REBUILT_PROGRAMS,
    &INPUT_CHANGES,
    &UNOPENED_INPUTS,
    &NO_PASS_COUNTS,
    &RAM_BUDGET_UNUSED,
    &RAM_BUDGET_UNSET,
    &BUILT_FOR_GIT,
];
