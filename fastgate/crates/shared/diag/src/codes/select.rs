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

pub const UNKNOWN_NAME: Code = Code {
    id: "FG4002",
    exit: ExitClass::Usage,
    title: "a name refers to no target or group",
    explain: "Only a config in the old form, `fastgate.toml`, can cause this. A name in a rule's \
`owner`, or in `reaches`, `selects` or `covered-by`, must be a declared `[target.<name>]` or \
`[group.<name>]`, or `@default`, which stands for every default target. A name that refers to \
nothing would drop the targets it was meant to reach. The message lists the names declared.",
    next: Some("fastgate help selection"),
};

pub const NAME_CLASH: Code = Code {
    id: "FG4003",
    exit: ExitClass::Usage,
    title: "a name is both a target and a group, or is reserved",
    explain: "Only a config in the old form, `fastgate.toml`, can cause this. A target and a group \
share one namespace, because `owner` and `reaches` name either kind. `@default` is reserved for \
every default target. Rename one of the two.",
    next: Some("fastgate help selection"),
};

pub const BAD_COVER: Code = Code {
    id: "FG4004",
    exit: ExitClass::Usage,
    title: "a `covered-by` entry is not a target that can cover this one",
    explain: "Only a config in the old form, `fastgate.toml`, can cause this. `covered-by` names \
other targets whose run does this target's work too. Each name must be a target, not a group or \
`@default`, and not the target itself. The covering relation cannot loop, because then no target \
in the loop could be judged covered.",
    next: Some("fastgate help selection"),
};

pub const GROUP_IN_SELECTS: Code = Code {
    id: "FG4006",
    exit: ExitClass::Usage,
    title: "a `selects` list names a group with work in it",
    explain: "Only a config in the old form, `fastgate.toml`, can cause this. `selects` picks \
targets directly and does not follow them, so a group named there adds no target, and every target \
the group reaches would be dropped without a word. Only an empty group, a marker such as `reaches \
= []`, may stand in a `selects` list. Name the group's targets instead, or make the selecting \
group `reaches` the group.",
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

pub const RULE_NEVER_WINS: Code = Code {
    id: "FG4011",
    exit: ExitClass::Usage,
    title: "a rule matches tracked files but never wins",
    explain: "Only a config in the old form, `fastgate.toml`, can cause this. Rules are tried in \
order and the first match takes a path. Every tracked file this rule matches is taken by an \
earlier rule, so the rule decides nothing today. Move it above the rule that takes its files, or \
delete it. The notes name the earlier rule for an example file.",
    next: Some("fastgate help selection"),
};

pub const FILE_UNOWNED: Code = Code {
    id: "FG4012",
    exit: ExitClass::Usage,
    title: "a tracked file matches no rule",
    explain: "Only a config in the old form, `fastgate.toml`, can cause this. A change to a path \
no rule matches runs every default target, because a guess would be worse than a full run. Give \
the file an owner, or an `ignore = true` rule when no check reads it.",
    next: Some("fastgate help selection"),
};

pub const OWNER_REACHES_NOTHING: Code = Code {
    id: "FG4013",
    exit: ExitClass::Usage,
    title: "an owner reaches no target a change can select",
    explain: "Only a config in the old form, `fastgate.toml`, can cause this. A rule gives its \
paths an owner, and following that owner's `reaches` and `selects` finds no default or affected \
target. A change to any of those paths therefore runs every default target, because a path meant \
to select something that selects nothing means the rules are wrong. Point the owner at the targets \
that check its paths, or make the rule `ignore = true` when none does.",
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
    explain: "Only a config in the old form, `fastgate.toml`, can cause this. A Rust target's \
`data-readers` says which packages read a data file of another package, and a run over a change \
leaves the other packages out. No tracked file matches the glob, or Cargo's workspace has no such \
package, or the package has no such integration test. The files or the test may have moved, and \
their readers would then be left out, so fastgate stops instead of passing without them. Correct \
the entry, or remove it when nothing reads the files any more.",
    next: Some("fastgate check"),
};

pub const READS_TABLE_BAD: Code = Code {
    id: "FG4016",
    exit: ExitClass::Usage,
    title: "a file or a program that `reads` names is not there",
    explain: "`reads` and `looks` name files that tests read and the target's boundary leaves out, \
such as a document or a file that Git ignores. They only add files to a pass, so an edit to one \
that they miss keeps the pass. An entry that names no package or program, or a glob that matches \
no file, adds nothing, so the check stops on it. A config in the old form keeps them in \
`.fastgate/reads.toml`; the check also stops on a table there that cannot be read, and a run then \
counts its inputs as without a table. Correct the entry that the message names, or remove it when \
nothing reads those files any more. As a warning: a Rust package with a build script or a proc \
macro can read files that no tool names. Name those that the boundary leaves out in an entry of \
its own, or write an empty one when there are none. A Go target built from a package with cgo, \
SWIG or assembly keeps no pass, and no entry changes that. When nobody can list what a program \
reads, write `reuse: false` on its target.",
    next: Some("fastgate check"),
};

pub const NO_DEFAULT_TARGETS: Code = Code {
    id: "FG4020",
    exit: ExitClass::CouldNotRun,
    title: "the plan must run every default target, and there is none",
    explain: "A full run and a change whose effect is not known run every default target, because \
a guess would be worse than a full run. The config has none: each group of tests says `when: \
asked`. That run would check nothing, and a check that could not run never passes. Take `when: \
asked` out of the groups that a full run needs.",
    next: Some("fastgate help selection"),
};

pub const EXCLUDED_CHECK_TRIGGER: Code = Code {
    id: "FG4021",
    exit: ExitClass::CouldNotRun,
    title: "an owner exception kept a check unit out of the plan",
    explain: "Only a config in the old form, `fastgate.toml`, can cause this. A changed path \
matched an earlier owner rule that would reach a unit of this rung, but the rule's exception \
excluded the path. That unit is neither selected nor covered. Check the exception and the rung's \
follows list.",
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

pub const ALL: &[&Code] = &[
    &BAD_GLOB,
    &UNKNOWN_NAME,
    &NAME_CLASH,
    &BAD_COVER,
    &GROUP_IN_SELECTS,
    &RULE_MATCHES_NOTHING,
    &RULE_NEVER_WINS,
    &FILE_UNOWNED,
    &OWNER_REACHES_NOTHING,
    &READS_MATCHES_NOTHING,
    &DATA_READER_MISSING,
    &READS_TABLE_BAD,
    &NO_DEFAULT_TARGETS,
    &EXCLUDED_CHECK_TRIGGER,
    &TEST_INPUTS_UNKNOWN,
    &SAME_TESTS,
    &COMPUTED_PROGRAM,
    &STALE_DATA_NAME,
    &TOOL_UNANSWERED,
    &WRAPPER_UNSEEN,
];
