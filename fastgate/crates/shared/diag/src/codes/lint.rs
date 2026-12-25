//! Codes for lint, fix, format and typecheck.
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
project's tools, such as with its own setup command, and run again. As a warning it names a folder \
that fastgate never opens, since its path holds a name such as `.env`. The unit ran a program from \
there, but fastgate keeps no pass of it, so each run checks again. Rename the folder.",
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
    explain: "Only a config in the old form, `fastgate.toml`, can cause this. A lint, format or \
typecheck unit is selected by `follows`: it runs when the changes reach a target or group it \
names, as a project can map each selected test target to its check target, or when its own `reads` \
match a changed path. The test plan is made without check units, so adding one never changes which \
tests run. A rule that gives a check unit a path, or a `reaches` or `selects` that names one, \
would put it in the test plan, so each is refused; a default unit with no `follows` and no `reads` \
could never be selected, so it is refused too. A test target is selected by its rules, so it has \
no `follows`.",
    next: Some("fastgate check"),
};

pub const INPUT_CHANGED: Code = Code {
    id: "FG9013",
    exit: ExitClass::CouldNotRun,
    title: "a file the check read changed while it ran",
    explain: "fastgate compares file metadata before and after a check. A tracked file, selected \
untracked file, or checker configuration changed during the run, so the check has no verdict for \
the current files. Stop the edits and run the check again. A gate does the same for all of its \
parts together: it is green only when each of them read the same files, so it says this too when a \
file that a part reads changed after that part had ended. That is a file that Git tracks, new \
source code, or a file that a target's `reads` spells out by its path. Where a target itself \
writes such a file that it reads, name the file in the target's `writes`, or in the `writes` of \
its recipe that writes it. Neither helps when a built-in lint, format or typecheck tool reads the \
file too, because that tool checked the older bytes: run what writes the file before the gate and \
commit the result, since the same bytes written again end no gate. When the cause says permission \
denied, a file or folder the check reads could not be read, Git-ignored ones included, so no \
change could be ruled out: give the user that runs fastgate read access to it, or, if no check \
reads it, list its name in `.fastignore`, such as `/pgdata/` for a database volume. The scan \
leaves out a listed name below the checkout, as every key does, unless Git tracks that path or \
something below it. It also leaves out Cargo's build folder when Git ignores all of it, because a \
test run beside the check writes there, so a check that reads a generated file in it without \
naming the file does not notice a change to that file; a file that the tool names still counts, \
and `!/target/` in `.fastignore` has the whole folder watched. An ignored folder that another \
command makes during the check, such as `logs/`, is left out too when it holds nothing that a tool \
of the check reads: no source, no config and no package.",
    next: Some("fastgate config show"),
};

pub const NO_CHECK_CONFIG: Code = Code {
    id: "FG9014",
    exit: ExitClass::CouldNotRun,
    title: "a check rung has no unit that a change can select",
    explain: "A lint, format or typecheck rung is planned from the units that the changes select. \
The project's config has no such unit for this rung, so no change could select one, and an empty \
plan would read as a pass. A boundary with a `language` has these checks by itself when the \
project has the tool. Take `lint: false` or the like out where the config turns one off, name the \
tool below `tools` in `.fastgate/languages/<language>.yaml`, or write the project's own command \
under `custom`. When the config has no unit at all for the lint or typecheck rung, `fastgate gate` \
reports that rung as `could-not-run`, because a gate that passes with it would read as green for \
code no tool checked. Add a unit, or, when the project has none on purpose, write `gate: { \
without: [lint] }` or `[typecheck]` in `.fastgate/fastgate.yaml`.",
    next: Some("fastgate config show"),
};

pub const REPORT_LIMIT: Code = Code {
    id: "FG9015",
    exit: ExitClass::CouldNotRun,
    title: "a unit's lint reports passed its limit",
    explain: "Each lint unit has its own allowance for the bytes its tool reports and the findings \
fastgate keeps from them. The message names the unit and the limit it passed. Its reports did not \
fit, so fastgate cannot give a complete verdict for it. Split the unit into smaller ones.",
    next: Some("fastgate lint --help"),
};

pub const UNCOVERED_SOURCE: Code = Code {
    id: "FG9016",
    exit: ExitClass::CouldNotRun,
    title: "changed source was not covered by a native gate check",
    explain: "The gate requires verified coverage of changed source. Configure a unit that checks the file and follows the targets its changes reach.",
    next: Some("fastgate check"),
};

pub const ONE_RUNG: Code = Code {
    id: "FG9017",
    exit: ExitClass::CouldNotRun,
    title: "a language is checked on one gate rung only",
    explain: "`fastgate gate` needs a passing native unit of a changed file's language on each \
lint and typecheck rung it runs. A unit checks this language on one of the two, and no unit on the \
other rung checks the same folder, so the first edit to such a file stops the gate with FG9016. Do \
what the warning says, or name the rung in `gate.without` in `.fastgate/fastgate.yaml` when the \
project runs no check of its kind. The warning never changes the exit code.",
    next: Some("fastgate check"),
};

pub const TYPESCRIPT_CHECKER: Code = Code {
    id: "FG9018",
    exit: ExitClass::CouldNotRun,
    title: "the TypeScript checker of a tsc target",
    explain: "A `tsc` target is checked by `bun check` when Bun 1.5 or later is found for the \
project: its pin first (`.bun-version`, `.tool-versions`, `mise.toml` or `packageManager`), then \
`PATH`. It stays on tsc, with a warning that says why, when no such Bun is found, the Bun found is \
not the pinned one, the project uses Yarn Plug'n'Play, or its tsconfig has `references` or \
`contentMappers`. A Bun check warns where its parity with tsc is weakest: a TypeScript version \
other than the project's, and `strict` off. A tsconfig with a `transform` plugin stops the check \
unless the project's tsc is patched, because only a patched compiler reports that plugin's errors. \
Write `tools: { typecheck: tsc }` in `.fastgate/languages/typescript.yaml` to keep tsc.",
    next: Some("fastgate config show"),
};

pub const REPORT_FULL: Code = Code {
    id: "FG9019",
    exit: ExitClass::CouldNotRun,
    title: "a lint run's report is full",
    explain: "A lint or typecheck run keeps every unit's findings until it writes its report, and \
one run keeps at most 100,000 findings in 8 MiB of written report. A unit whose findings did not \
fit in what was left is shown as not run, without its findings, and the message names it with its \
count and size. A stored pass that its check contradicts is still dropped, and clean units still \
pass. Run fewer units at a time, such as one boundary, or fix the findings the other units \
reported first.",
    next: Some("fastgate lint --help"),
};

pub const WAIVER_MATCHES_NOTHING: Code = Code {
    id: "FG9020",
    exit: ExitClass::CouldNotRun,
    title: "a gate.without-paths glob matches no tracked file",
    explain: "An `except` glob below `lint` or `typecheck` in a boundary says that the changed \
sources it matches need no such check, but no file Git tracks matches it, so it is stale or \
misspelled. Fix the glob, or remove it. A glob that matches no file of one change is normal and \
quiet; this warning comes only from `fastgate check`, and never changes the exit code.",
    next: Some("fastgate check"),
};

pub const UNIT_NOT_FOLLOWED: Code = Code {
    id: "FG9021",
    exit: ExitClass::Usage,
    title: "a check unit did not run for a file of its own boundary",
    explain: "Only a config in the old form, `fastgate.toml`, can cause this. A lint, format, \
typecheck or check unit without `follows` runs when a file of its boundary changes. An explicit \
`follows` replaces that, so the unit runs only for the names in the list. The changed file belongs \
to the unit's boundary and reached none of them. Add the boundary's name to `follows` when the \
unit reads such files. The warning never changes the exit code.",
    next: Some("fastgate help selection"),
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
    &INPUT_CHANGED,
    &NO_CHECK_CONFIG,
    &REPORT_LIMIT,
    &UNCOVERED_SOURCE,
    &ONE_RUNG,
    &TYPESCRIPT_CHECKER,
    &REPORT_FULL,
    &WAIVER_MATCHES_NOTHING,
    &UNIT_NOT_FOLLOWED,
];
