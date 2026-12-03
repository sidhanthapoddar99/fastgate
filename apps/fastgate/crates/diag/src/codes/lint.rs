//! Codes for the lint area, `fastgate lint`, `fix`, `format`, `typecheck` and `lint-tests`:
//! `FG9000` to `FG9999`.
//! Add each new code to `ALL`.
//!
//! A tool that could not run, or whose output could not be read, exits 3, because a check that
//! could not run never passes. Findings exit 1.

use crate::{Code, ExitClass};

pub const FINDINGS: Code = Code {
    id: "FG9001",
    exit: ExitClass::Failed,
    title: "a lint, format or typecheck tool found problems",
    explain: "The tools ran and reported findings that fail the check: a lint error, a file the \
formatter would change, or a type error. Each finding names its file, line, column, rule and tool. \
Each tool's safe fixes and its formatter clear some of them; the rest need a person.",
    next: Some("fastgate config show"),
};

pub const TOOL_MISSING: Code = Code {
    id: "FG9002",
    exit: ExitClass::CouldNotRun,
    title: "a tool's program could not be started",
    explain: "fastgate runs each unit's tool from the unit's `tool` launcher, in the unit's root \
folder. The program was not found or could not start, so the unit was not checked. Install the \
project's tools, such as with its own setup command, and run again.",
    next: Some("fastgate config show"),
};

pub const TOOL_VERSION: Code = Code {
    id: "FG9003",
    exit: ExitClass::CouldNotRun,
    title: "a tool's version is not the one the unit pins",
    explain: "A linter upgrade changes findings, so each unit pins the version it accepts, and \
fastgate reads the tool's own version before it runs it. The version found differs from the pin, \
or could not be read, so the unit was not checked: fastgate never falls back to another version. \
Install the pinned version, or change the pin on purpose.",
    next: Some("fastgate config show"),
};

pub const TOOL_OUTPUT: Code = Code {
    id: "FG9004",
    exit: ExitClass::CouldNotRun,
    title: "a tool's output could not be read",
    explain: "fastgate reads each tool's report, its JSON where it has one, and judges the unit from \
it. The tool printed something fastgate could not read, or exited with a code its report does not \
explain, such as a crash, a bad config or a failure with no finding. The unit is reported as not \
checked. The message gives the exit code or the part of the report that failed validation.",
    next: Some("fastgate config show"),
};

pub const TOOL_TIMEOUT: Code = Code {
    id: "FG9005",
    exit: ExitClass::CouldNotRun,
    title: "a tool ran past its time limit and was stopped",
    explain: "Each tool run has a time limit, so a hung tool cannot hold the gate. The tool was \
stopped before it finished, so the unit was not checked.",
    next: Some("fastgate config show"),
};

pub const NO_FILES: Code = Code {
    id: "FG9007",
    exit: ExitClass::CouldNotRun,
    title: "a unit's paths hold no file its tool checks",
    explain: "A unit names the folders or globs its tool checks. None of them holds a file of a kind \
the tool reads, so the unit would check nothing, and a check of nothing is not a pass. Fix the unit's \
`paths` or `root`.",
    next: Some("fastgate check"),
};

pub const BAD_UNIT: Code = Code {
    id: "FG9008",
    exit: ExitClass::Usage,
    title: "a unit's settings are not valid",
    explain: "A lint, format or typecheck unit names its tool, the folder it runs in, the paths it \
checks, its launcher and the version it pins. One of them is wrong, such as a glob that does not \
compile or an empty launcher. The message names the unit and the setting.",
    next: Some("fastgate check"),
};

pub const CHECK_UNIT_SHAPE: Code = Code {
    id: "FG9009",
    exit: ExitClass::Usage,
    title: "a check unit is shaped so selection could take it for a test, or a test target follows one",
    explain: "A lint, format or typecheck unit is selected by `follows`: it runs when the changes \
reach a target or group it names, as Studio maps each selected test target to its check target, or \
when its own `reads` match a changed path. The test plan is made without check units, so adding one \
never changes which tests run. A rule that gives a check unit a path, or a `reaches` or `selects` that \
names one, would put it in the test plan, so each is refused; a default unit with no `follows` and no \
`reads` could never be selected, so it is refused too. A test target is selected by its rules, so it \
has no `follows`.",
    next: Some("fastgate check"),
};

pub const TEST_FILE_UNREAD: Code = Code {
    id: "FG9010",
    exit: ExitClass::CouldNotRun,
    title: "a test file could not be read or parsed whole",
    explain: "fastgate reads each test file with its language's tree-sitter grammar to find its \
tests. The file could not be read, or its syntax tree holds errors, so a test inside the broken part \
may be missed and the file's tests were not all measured. It is an error when a rule that applies to \
the file is set to fail, and a warning otherwise. Fix the syntax, or check that the file is in the \
language its extension names.",
    next: Some("fastgate check"),
};

pub const TEST_RULE_SETTING: Code = Code {
    id: "FG9011",
    exit: ExitClass::Usage,
    title: "a test-code rule's setting is wrong",
    explain: "Each test-code rule takes a limit and a level, `off`, `warn` or `fail`, for the \
project and for the paths an override names. An override's glob does not compile, a limit is zero, \
or a heuristic is set to fail: test-logic, test-sleep, test-real-clock, test-fixed-port, \
test-shared-path, test-global-env and test-shared-database only suggest a problem, so they warn at most, and only test-length and test-file-length may fail. Correct the setting.",
    next: Some("fastgate check"),
};

pub const TEST_FINDINGS: Code = Code {
    id: "FG9012",
    exit: ExitClass::Failed,
    title: "a test-code rule set to fail found a test over its limit",
    explain: "The project set a test-code rule to `fail`, and a test, a test file or a test module \
is over that rule's limit. Each finding names the test, its measure and the limit. Split the test by \
the cases or behaviours it holds, or, when it must stay whole, put `fastgate: allow <rule> -- \
<reason>` in a comment on it.",
    next: Some("fastgate lint-tests"),
};

pub const INPUT_CHANGED: Code = Code {
    id: "FG9013",
    exit: ExitClass::CouldNotRun,
    title: "a file the check read changed while it ran",
    explain: "fastgate compares file metadata before and after a check. A tracked file, selected \
untracked file, or checker configuration changed during the run, so the check has no verdict for \
the current files. Stop the edits and run the check again.",
    next: Some("fastgate config show"),
};

pub const NO_CHECK_CONFIG: Code = Code {
    id: "FG9014",
    exit: ExitClass::CouldNotRun,
    title: "a check rung has no unit to follow the changes",
    explain: "A lint, format or typecheck rung is planned from the units that `follows` the targets \
the changes reach. The project's config loads no unit with `follows` for this rung, so no change could \
select one, and an empty plan would read as a pass. Give the rung's units `follows`, naming the test \
targets or groups whose changes they check.",
    next: Some("fastgate config show"),
};

pub const REPORT_LIMIT: Code = Code {
    id: "FG9015",
    exit: ExitClass::CouldNotRun,
    title: "lint reports exceeded their combined limit",
    explain: "Lint uses an allowance for the bytes native tools report and the findings it collects. \
The reports did not fit, so fastgate cannot give a complete verdict. Run smaller groups of checks.",
    next: Some("fastgate lint --help"),
};

pub const UNCOVERED_SOURCE: Code = Code {
    id: "FG9016",
    exit: ExitClass::CouldNotRun,
    title: "changed source was not covered by a native gate check",
    explain: "The gate requires verified coverage of changed source. Select a unit that checks the file, or declare a reasoned gate-coverage-exempt entry when the project intentionally omits that check.",
    next: Some("fastgate check"),
};

pub const ALL: &[&Code] = &[
    &FINDINGS,
    &TOOL_MISSING,
    &TOOL_VERSION,
    &TOOL_OUTPUT,
    &TOOL_TIMEOUT,
    &NO_FILES,
    &BAD_UNIT,
    &CHECK_UNIT_SHAPE,
    &TEST_FILE_UNREAD,
    &TEST_RULE_SETTING,
    &TEST_FINDINGS,
    &INPUT_CHANGED,
    &NO_CHECK_CONFIG,
    &REPORT_LIMIT,
    &UNCOVERED_SOURCE,
];
