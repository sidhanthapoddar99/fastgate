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

pub const HEAVY_WITHOUT_BUDGET: Code = Code {
    id: "FG6003",
    exit: ExitClass::Usage,
    title: "a heavy-tier target sets no budget",
    explain: "Only a config in the old form, `fastgate.toml`, can cause this. A fast-tier target \
takes `test.budget` for each test case. A heavy-tier target holds slow cases on purpose, such as \
sweeps and real limits, so the fast budget would fail them and no other number is written down. \
Set `budget` on the target, such as `budget = \"5m\"`; raising a budget is a recorded decision.",
    next: Some("fastgate config explain checks.case-limit"),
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
    exit: ExitClass::Failed,
    title: "a test case took longer than its `case-limit`",
    explain: "The case passed, but its own time was over the target's `case-limit`, on a machine \
that was not over-full. Every earlier speed-up decayed because nothing failed when a test grew \
slow, so a slow case fails. Make the case faster, split it, or move it to a group of its own with \
a higher `case-limit`; raising a limit is a recorded decision. The runner itself stops a case at \
three times its `case-limit`.",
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
    explain: "The runner listed no case for the target. A suite that finds nothing proves nothing, \
and the usual cause is a filter or a package name that no longer matches, so it fails. Fix the \
target's `packages`, `files`, `only` or `except`.",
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
    title: "no path changed, so nothing was checked",
    explain: "`run --changed <ref>` found no change since the merge base, so no target was selected. A \
run that checked nothing cannot pass. Run the full set with `fastgate run`, or name targets.",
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
    explain: "Targets and parts share one run when preparation or shared resources require it.",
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
    explain: "One or more targets used a build another target of this run made after their own \
inputs or compiler changed. Their result is for the code before the change and was not stored as \
a reusable pass. Run again to test the current code.",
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
the code as it is now, and it is deleted. When every other target passed and kept its pass, the \
run starts the target once at the end, its result counts, and this is a warning. Otherwise the run \
ends here: run again, and the next run starts the target. When a run writes such a file each time, \
the target runs each time. Name the file or its folder in `.fastignore` if no test reads it, or \
give the target `reuse: false`.",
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

pub const PROJECT_DRIVER: Code = Code {
    id: "FG6043",
    exit: ExitClass::Usage,
    title: "the project driver selects its own test inputs",
    explain: "Only a config in the old form, `fastgate.toml`, can cause this. The final `{args}` hands selection to a project command. Its results are valid for this run. To reuse passes, remove the driver and set `paths` and `args` on the native runner.",
    next: Some("fastgate help config-files"),
};

pub const BUN_EXTRA_ARGS: Code = Code {
    id: "FG6044",
    exit: ExitClass::Usage,
    title: "extra Bun arguments can change the selected test files",
    explain: "This target runs fresh. To reuse passes of single files, remove `flags`. Set `bunfig` for a config of its own.",
    next: Some("fastgate config schema --boundary"),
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

pub const MAY_NOT_FIT: Code = Code {
    id: "FG6046",
    exit: ExitClass::Failed,
    title: "a file changed between a run's recipes and its targets",
    explain: "A recipe read or made a file, or may have, and then somebody changed the file before \
the targets that need the recipe started. The targets ran with what the recipe made from the old \
file, so their results may not fit the files as they are now. No pass was stored for them. Run \
again to test the current files. If a recipe itself writes the file, name it in the recipe's \
`writes`. If another target writes it, such as a program in Cargo's target folder, name what each \
recipe reads in its `reads`: a recipe without them may have read every file, or looked for one \
that is new. If no test reads the file, add it to `.fastignore`. The warning never changes the \
exit code.",
    next: Some("fastgate run"),
};

pub const PASS_NOT_WITHDRAWN: Code = Code {
    id: "FG6047",
    exit: ExitClass::CouldNotRun,
    title: "a failure could not end an older pass",
    explain: "After a failure no older pass of the target over the same files may answer. fastgate \
writes the failure down before it tells it. Where nothing can be written, such as on a full disk, it \
deletes the target's stored passes instead. While the store takes no new file, no stored pass answers \
at all, so each target runs. The message says which of these did not work. When an older pass could \
not be withdrawn, it can answer again once the store can be written. When the disk did not confirm \
the failure, only a power cut can lose it. Make room on the disk that holds fastgate's home, and run \
the target once with `--no-cache` if you do not trust its next pass. The results of this run count, \
and the warning never changes the exit code.",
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

pub const ALL: &[&Code] = &[
    &SERIAL_PARTS,
    &UNKNOWN_STEP,
    &FOREIGN_KEY,
    &HEAVY_WITHOUT_BUDGET,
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
    &PROJECT_DRIVER,
    &BUN_EXTRA_ARGS,
    &OTHER_COMPILER,
    &MAY_NOT_FIT,
    &PASS_NOT_WITHDRAWN,
    &MAKES_NOTHING,
    &RECIPE_UNKEPT,
];
