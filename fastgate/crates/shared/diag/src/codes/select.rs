//! Codes for the select area: `FG4000` to `FG4999`. Add each new code to `ALL`.
//!
//! Config errors exit 2, because each is fixed by an edit to the selection rules. The `FG401x` codes
//! are the warnings `fastgate check` gives when the rules are measured against the tracked files.
//! `FG4020` and up are plans that cannot be checked, which exit 3.

use crate::{Code, ExitClass};

pub const BAD_GLOB: Code = Code {
    id: "FG4001",
    exit: ExitClass::Usage,
    title: "a glob is not valid",
    explain: "Every glob in `paths`, `reads`, `writes`, `files` and `except` is compiled with `/` \
as a literal separator: `*` and `?` stay inside one folder, and `**` must be a whole path \
component, as in `apps/**` or `**/README.md`. A glob is relative to the project root, so it cannot \
start with `/` or `./` or hold a `..` component, because such a glob never matches a changed path. \
A shell `case` star crosses folders; port `docker/compose*.yaml` as `docker/compose*.yaml` and \
`docker/compose*/**/*.yaml` when both were meant.",
    next: Some("fastgate help selection"),
};

pub const RULE_MATCHES_NOTHING: Code = Code {
    id: "FG4010",
    exit: ExitClass::Usage,
    title: "a rule matches no tracked file",
    explain: "No file git tracks under the project root matches the rule. The rule may be stale, after a \
move or a deletion, or its glob may be wrong, such as `*` where `**` was meant. A rule kept for files not \
yet written is fine; the warning never changes the exit code.",
    next: Some("fastgate help selection"),
};

pub const READS_MATCHES_NOTHING: Code = Code {
    id: "FG4014",
    exit: ExitClass::Usage,
    title: "a `reads` glob matches no tracked file",
    explain: "A target's `reads` select it whenever a matching path changes. No file git tracks under \
the project root matches this glob, so no change can select the target through it: the file may have \
moved or been deleted, or the glob may be wrong. A glob kept for a file not yet written is fine; the \
warning never changes the exit code.",
    next: Some("fastgate help selection"),
};

pub const DATA_READER_MISSING: Code = Code {
    id: "FG4015",
    exit: ExitClass::Usage,
    title: "a `data-readers` entry names a file, a package or a test that is not there",
    explain: "A Rust or C test group's `data-readers` promises which tests read files matched by \
each glob, so a run over a change leaves other tests out. No file matches the glob, or the workspace \
has no such package or test. The files or the test may have moved, and their readers would then be \
left out, so fastgate stops instead of passing without them. Correct the entry, or remove it when \
nothing reads the files any more.",
    next: Some("fastgate check"),
};

pub const NO_DEFAULT_TARGETS: Code = Code {
    id: "FG4020",
    exit: ExitClass::CouldNotRun,
    title: "the plan must run every default target, and there is none",
    explain: "A full run and a change whose effect is not known run every default target, because \
a guess would be worse than a full run. The config has none: each group of tests says `when: \
asked`. That run would check nothing, and a check that could not run never passes. Take `when: \
asked` out of the groups that a full run needs. A project with no test groups can still pass.",
    next: Some("fastgate help selection"),
};

pub const TEST_INPUTS_UNKNOWN: Code = Code {
    id: "FG4022",
    exit: ExitClass::CouldNotRun,
    title: "some test inputs could not be determined",
    explain: "The language's input scan could not identify every file the tests may read. \
The warning names the part of the scan to check. It appears once per checkout and does not \
change the test result or the rules for reusing a pass.",
    next: Some("fastgate check"),
};

pub const SAME_TESTS: Code = Code {
    id: "FG4023",
    exit: ExitClass::Usage,
    title: "two test targets run the same tests",
    explain: "The targets have the same runner, folder, tests and settings, so a run that takes \
both runs every test twice. fastgate never leaves one out by itself. Give each its own tests with \
`files`, `packages`, `only` or `except`, or remove one. The warning never changes the exit code.",
    next: Some("fastgate help selection"),
};

pub const COMPUTED_PROGRAM: Code = Code {
    id: "FG4024",
    exit: ExitClass::Usage,
    title: "a script chooses a program at run time",
    explain: "The command may read files outside its target's boundary. Its pass counts all tracked files. Use a literal program name to narrow the inputs. A recipe, a service or a `custom` can say in `reads` what it opens instead. If the program reads external state, write `reuse: false` on the target.",
    next: Some("fastgate help selection"),
};

pub const STALE_DATA_NAME: Code = Code {
    id: "FG4025",
    exit: ExitClass::Usage,
    title: "a data name no longer matches its script",
    explain: "Check the files and names below `checks.data-names` in `.fastgate/fastgate.yaml`. Remove an entry when the script or word is gone.",
    next: Some("fastgate config explain checks.data-names"),
};

pub const TOOL_UNANSWERED: Code = Code {
    id: "FG4026",
    exit: ExitClass::CouldNotRun,
    title: "a tool did not say its version",
    explain: "A pass names the tool that made it, so fastgate asks the tool before the run, as the \
runner starts it. This tool gave no answer. The tests run and their result is right, but their pass \
is not stored, so the next run runs them again. The warning ends with what the tool said. When mise \
does not trust a config file yet, it names the file, and the next command trusts it. Read the file \
first, because mise then runs the commands in it. It also comes for a `wrap` under which \
fastgate's own program does not answer, or that leads to another folder, a container, another \
machine or another user, because the pass counts what the `wrap` sets and what the programs under \
it can read. A run waits 60 seconds for an answer, and waits for the same one again only after a \
command of the project ran. The note says how long it waited in all. It does not change the exit \
code.",
    next: Some("fastgate check"),
};

pub const WRAPPER_UNSEEN: Code = Code {
    id: "FG4027",
    exit: ExitClass::Usage,
    title: "mise starts a program through a wrapper",
    explain: "A `[wrappers]` table in one of mise's config files makes mise start another program in \
place of a command. A pass counts every config file that mise reads there, so a change to one of \
them runs the target again. What the wrapper's own program does and reads does not count, so a pass \
can outlive a change to it. After such a change, run once with `--no-cache`. The warning does not \
change the exit code.",
    next: Some("fastgate run --no-cache"),
};

pub const CARGO_OFFLINE: Code = Code {
    id: "FG4028",
    exit: ExitClass::Usage,
    title: "Cargo could not supply the dependency graph offline",
    explain: "Without the resolved graph fastgate cannot tell which packages a source edit reaches. \
It keeps the full package selection. Check that Cargo can resolve the workspace offline.",
    next: Some("cargo metadata --offline --all-features --format-version 1"),
};

pub const ALL: &[&Code] = &[
    &BAD_GLOB,
    &RULE_MATCHES_NOTHING,
    &READS_MATCHES_NOTHING,
    &DATA_READER_MISSING,
    &NO_DEFAULT_TARGETS,
    &TEST_INPUTS_UNKNOWN,
    &SAME_TESTS,
    &COMPUTED_PROGRAM,
    &STALE_DATA_NAME,
    &TOOL_UNANSWERED,
    &WRAPPER_UNSEEN,
    &CARGO_OFFLINE,
];
