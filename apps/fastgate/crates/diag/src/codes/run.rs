//! Codes for the run area: `FG6000` to `FG6999`. Add each new code to `ALL`.
//!
//! `FG600x` are config errors in the runner keys, which exit 2. `FG601x` are checks that ran and
//! failed, which exit 1. `FG602x` are checks that could not run or could not be judged, which exit
//! 3, because nothing is known about them. `FG604x` are faults in a tool's own config.

use crate::{Code, ExitClass};

pub const UNKNOWN_STEP: Code = Code {
    id: "FG6001",
    exit: ExitClass::Usage,
    title: "a target needs a step that is not declared",
    explain: "Each name in a target's `needs` must be a `[step.<name>]` in the project config. A step \
runs once per run, before the first target that needs it, so a name that refers to nothing would let the \
target run without what it reads. Declare the step, or remove the name.",
    next: Some("fastgate config explain step"),
};

pub const FOREIGN_KEY: Code = Code {
    id: "FG6002",
    exit: ExitClass::Usage,
    title: "a key is set that this target's runner does not read",
    explain: "Some target keys belong to one runner: `command` and `junit` to `runner = \"command\"`; \
`manifest`, `packages`, `features`, `filter`, `run-ignored` and `target-dir` to `runner = \"rust\"`. \
A key the runner does not read would do nothing without a word, so it is an error. Remove it, or change \
the runner.",
    next: Some("fastgate config explain target"),
};

pub const HEAVY_WITHOUT_BUDGET: Code = Code {
    id: "FG6003",
    exit: ExitClass::Usage,
    title: "a heavy-tier target sets no budget",
    explain: "A fast-tier target takes `defaults.budget` for each test case. A heavy-tier target holds \
slow cases on purpose, such as sweeps and real limits, so the fast budget would fail them and no other \
number is written down. Set `budget` on the target, such as `budget = \"5m\"`; raising a budget is a \
recorded decision.",
    next: Some("fastgate config explain defaults.budget"),
};

pub const CASE_FAILED: Code = Code {
    id: "FG6010",
    exit: ExitClass::Failed,
    title: "a test case failed",
    explain: "The case ran and its test reported a failure, or its process ended with a failing status. \
The output names the case, its first lines of output and the command that reruns it alone; the full \
output is in the target's log.",
    next: Some("fastgate run --max-output 100"),
};

pub const OVER_BUDGET: Code = Code {
    id: "FG6011",
    exit: ExitClass::Failed,
    title: "a test case ran over its time budget",
    explain: "The case passed, but its own time was over the target's `budget`, on a machine that was \
not over-full. Every earlier speed-up decayed because nothing failed when a test grew slow, so a slow case \
fails. Make the case faster, split it, or move it to the heavy tier with its own budget; raising a budget \
is a recorded decision. The runner itself stops a case at three times its budget.",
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
    explain: "The runner listed no case for the target. A suite that finds nothing proves nothing, and \
the usual cause is a filter or a package name that no longer matches, so it fails. Fix the target's \
`filter`, `packages` or `manifest`.",
    next: Some("fastgate config show"),
};

pub const NOT_RUN: Code = Code {
    id: "FG6020",
    exit: ExitClass::CouldNotRun,
    title: "a selected case has no result",
    explain: "The run selected the case from the runner's own list, but the runner's report holds no \
result for it. A run that covered fewer cases than it selected cannot pass, because a green run that \
covers the wrong cases looks like any other green run.",
    next: Some("fastgate run --max-output 100"),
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
    next: Some("fastgate run --max-output 100"),
};

pub const UNJUDGED: Code = Code {
    id: "FG6023",
    exit: ExitClass::CouldNotRun,
    title: "a case ran over its budget on an over-full machine",
    explain: "The case's own time was over its budget, but the machine was over-full while it ran, so \
the load, not the test, may be slow. The case is neither passed nor failed. Run it again when the \
machine is quieter.",
    next: Some("fastgate times --slowest 10"),
};

pub const CANNOT_START: Code = Code {
    id: "FG6024",
    exit: ExitClass::CouldNotRun,
    title: "a runner's program could not be started",
    explain: "fastgate could not start the target's program, its `wrap` prefix, or the runner's tool, \
such as `cargo-nextest`. Install the tool the project pins, for example with `mise install`.",
    next: Some("mise install"),
};

pub const STEP_FAILED: Code = Code {
    id: "FG6025",
    exit: ExitClass::CouldNotRun,
    title: "a step failed, so the targets that need it did not run",
    explain: "A `[step.<name>]` ended with a failing status. The targets that need it read what it makes, \
so they were not run, and nothing is known about them. The step's log holds its output.",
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

pub const NO_QUEUE: Code = Code {
    id: "FG6028",
    exit: ExitClass::CouldNotRun,
    title: "the run took no share of the machine",
    explain: "No machine queue is wired in yet, so the run reserved nothing and sized its width from the \
machine's own thread count. Other runs on the machine may slow it. This is a warning; it never changes \
the exit code.",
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
    next: Some("fastgate run --max-output 100"),
};

pub const PRIORITIES_REJECTED: Code = Code {
    id: "FG6034",
    exit: ExitClass::CouldNotRun,
    title: "nextest refused the slow-first order, so the target ran without it",
    explain: "fastgate writes the cases that were slowest in earlier runs into nextest's tool config, so \
they start first. When nextest refuses that config before any test starts, the target runs again with \
no order, which costs time but no result. The log shows nextest's reason.",
    next: Some("fastgate times --slowest 10"),
};

pub const POSTSUBMIT_TOOLS: Code = Code {
    id: "FG6035",
    exit: ExitClass::CouldNotRun,
    title: "the postsubmit tool environment could not be verified",
    explain: "Fastgate needs a complete and matching tool environment to credit a postsubmit \
result or attribute an exact failure. The cause names a missing executable, a failed tool probe, \
or a change in the environment during replay.",
    next: Some("fastgate land status"),
};

pub const NO_GUARD: Code = Code {
    id: "FG6031",
    exit: ExitClass::CouldNotRun,
    title: "the memory guard is required but cannot start here",
    explain: "fastgate runs every target's children in a systemd user scope of their own, with swap off \
and memory read from its cgroup, so a build cannot exhaust the machine. Here `systemd-run --user --scope` \
does not work, so no target ran. On a machine with no user systemd, such as a CI container, set \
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

pub const NEXTEST_CONFIG: Code = Code {
    id: "FG6040",
    exit: ExitClass::Usage,
    title: "the project's nextest config undoes a fastgate setting",
    explain: "fastgate passes its own settings to nextest in a tool config, and a project's \
`.config/nextest.toml` beats a tool config. So the project file may not set a `slow-timeout` whose hard \
cap is above three times a target's budget, nor `on-timeout = \"pass\"`, because either would let a slow \
case pass. A wrapper script needs `experimental = [\"wrapper-scripts\"]` in the project file, because \
nextest refuses experimental features from a tool config.",
    next: Some("fastgate check"),
};

pub const UNDECLARED_INPUT: Code = Code {
    id: "FG6014",
    exit: ExitClass::Failed,
    title: "a target read an undeclared input",
    explain: "The input recorder saw a path the target's selected inventory does not cover. Track the file and declare which targets read it, or declare the step that produced it.",
    next: Some("fastgate check"),
};

pub const AUDIT_INCOMPLETE: Code = Code {
    id: "FG6050",
    exit: ExitClass::CouldNotRun,
    title: "a target's observed-input audit could not be verified",
    explain: "Only a complete, recent audit under the current rules can supply an input inventory. Run the target under the input recorder and correct the findings it reports.",
    next: Some("fastgate audit --help"),
};

pub const RECORDER_WITNESS_MISSING: Code = Code {
    id: "FG6051",
    exit: ExitClass::CouldNotRun,
    title: "the tool witness names an input the recorder did not account for",
    explain: concat!(
        "The tool independently reported an input that the recorded question tree could not verify. ",
        "The run supplies no cache record because its input evidence is incomplete."
    ),
    next: Some("fastgate audit --help"),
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
    next: Some("fastgate run --rerun"),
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
    &NO_QUEUE,
    &UNKNOWN_TARGET,
    &FILTER_MATCHES_NOTHING,
    &NEXTEST_CONFIG,
    &REPORT_DISAGREES,
    &PRIORITIES_REJECTED,
    &POSTSUBMIT_TOOLS,
    &NO_GUARD,
    &BAD_GUARD,
    &RECORDER_WITNESS_MISSING,
];
