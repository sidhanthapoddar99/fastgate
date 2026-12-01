//! Codes for the command line itself: `FG1000` to `FG1999`.

use crate::{Code, ExitClass};

pub const USAGE: Code = Code {
    id: "FG1001",
    exit: ExitClass::Usage,
    title: "the command line is wrong",
    explain: "A flag is missing its value, a required argument is missing, a value is not one the flag \
accepts, two flags conflict, or there are more arguments than the command takes. The message names \
the problem and its notes keep the parser's details, such as the allowed values; the command's own \
help lists every flag with its default and an example.\n\nExample: `fast-gate explain` takes one \
code, so `fast-gate explain FG1001 FG1002` fails with this code.",
    next: Some("fast-gate --help"),
};

pub const UNKNOWN_COMMAND: Code = Code {
    id: "FG1002",
    exit: ExitClass::Usage,
    title: "no command has this name",
    explain: "The word after `fast-gate`, or after a command that has subcommands, is not a command. \
When a command with a close name exists, the message names it. `fast-gate --help` lists every \
command in groups.\n\nExample: `fast-gate explian FG1001` suggests `fast-gate explain`.",
    next: Some("fast-gate --help"),
};

pub const UNKNOWN_FLAG: Code = Code {
    id: "FG1003",
    exit: ExitClass::Usage,
    title: "the command has no flag with this name",
    explain: "The flag is not one this command takes. When a flag with a close name exists, the message \
names it. `fast-gate <command> --help` lists every flag the command takes.\n\nExample: \
`fast-gate help --jsn` suggests `--json`. A word that does not start with `-` and that the command \
has no place for is FG1001.",
    next: Some("fast-gate --help"),
};

pub const UNKNOWN_TOPIC: Code = Code {
    id: "FG1004",
    exit: ExitClass::Usage,
    title: "no help topic or command has this name",
    explain: "`fast-gate help <name>` takes a topic, such as `config-files` or `exit-codes`, or a command, \
such as `explain`. `fast-gate help` with no name lists the topics and the commands.\n\nExample: \
`fast-gate help exit-code` suggests `exit-codes`.",
    next: Some("fast-gate help"),
};

pub const UNKNOWN_CODE: Code = Code {
    id: "FG1005",
    exit: ExitClass::Usage,
    title: "no error code has this id",
    explain: "`fast-gate explain <code>` takes a code fast-gate prints, such as `FG1001`: `FG` and four \
digits. `fast-gate explain` with no code lists every code with its title.",
    next: Some("fast-gate explain"),
};

pub const MISSING_COMMAND: Code = Code {
    id: "FG1006",
    exit: ExitClass::Usage,
    title: "a command is missing",
    explain: "`fast-gate` alone, or a command that groups subcommands, does nothing by itself. The \
message's notes list the commands or subcommands that fit, and the hint names the help that \
describes them. A gate that runs fast-gate with an empty command line fails here, with exit 2, \
rather than passing.\n\nExample: `fast-gate home` needs one of its subcommands, such as \
`fast-gate home status`.",
    next: Some("fast-gate --help"),
};

pub const NO_SCHEMA: Code = Code {
    id: "FG1007",
    exit: ExitClass::Usage,
    title: "this command has no JSON output to describe",
    explain: "`fast-gate schema <command>` prints the JSON Schema of a command's `--json` document. A \
command that only groups subcommands has no document of its own; ask for one of its subcommands. \
`fast-gate schema` with no command lists every command that has a schema.",
    next: Some("fast-gate schema"),
};

pub const OUTPUT: Code = Code {
    id: "FG1010",
    exit: ExitClass::CouldNotRun,
    title: "fast-gate could not write its output",
    explain: "Writing to stdout failed for a reason other than a closed pipe, such as a full disk. The \
result was not delivered, so nothing it reported is known. A reader that closes the pipe early, such \
as `head`, is not an error. Free the space or fix where the output goes, then run the command again; \
`fast-gate --version` shows whether fast-gate can write at all.",
    next: Some("fast-gate --version"),
};

pub const CURRENT_DIR: Code = Code {
    id: "FG1011",
    exit: ExitClass::CouldNotRun,
    title: "the current folder could not be read",
    explain: "fast-gate finds the project from the current folder. The folder no longer exists or cannot be \
read, so no project can be found. `pwd -P` shows whether the folder still exists; change to the \
project's folder and run the command again.",
    next: Some("pwd -P"),
};

pub const NOT_JSON: Code = Code {
    id: "FG1012",
    exit: ExitClass::CouldNotRun,
    title: "a value cannot be written as JSON",
    explain: "The command's result holds a value JSON cannot carry, such as a file path that is not \
UTF-8. fast-gate does not change the value to fit, because a reader would then act on a path that \
does not exist. The text form, without --json, shows the value.\n\nExample: a home at a path \
with bytes that are not UTF-8 makes `fast-gate home status --json` fail with this code, while \
`fast-gate home status` prints the path.",
    next: Some("fast-gate help json"),
};

pub const DOCTOR_FIX: Code = Code {
    id: "FG1013",
    exit: ExitClass::CouldNotRun,
    title: "doctor could not complete a requested repair",
    explain: "The machine repair stopped. Its cause names the system command or step. Read the \
proposal and inspect the current setting before running the repair again.",
    next: Some("fast-gate doctor"),
};

pub const BUILDS_PRUNE: Code = Code {
    id: "FG1014",
    exit: ExitClass::CouldNotRun,
    title: "the owned build cache could not be checked",
    explain: "Pruning needs an intact cache and machine queue. The cause names what could not be \
verified. Inspect the cache or wait for its writers to retire, then run the command again.",
    next: Some("fast-gate doctor"),
};

pub const NO_TERMINAL: Code = Code {
    id: "FG1015",
    exit: ExitClass::CouldNotRun,
    title: "the live view needs a terminal",
    explain: "`fast-gate tui` draws a full-screen view, which needs stdin and stdout to be a \
terminal. An agent, a pipe or a script gets this error instead of a screen it cannot leave. \
`fast-gate status --machine --json` gives the same numbers as one document.",
    next: Some("fast-gate status --machine"),
};

pub const TERMINAL: Code = Code {
    id: "FG1016",
    exit: ExitClass::CouldNotRun,
    title: "the terminal could not be used",
    explain: "The live view could not set up, draw on or read the terminal. The cause names the \
step. The terminal is restored before fast-gate exits.",
    next: Some("fast-gate status --machine"),
};

pub const PANIC: Code = Code {
    id: "FG1900",
    exit: ExitClass::Crashed,
    title: "fast-gate crashed",
    explain: "fast-gate hit a bug and stopped. The process exits 70, never 1, so a crash is never read \
as a failing check, and never 101, so it is never read as a cargo failure. Nothing it was asked to \
check is known to pass or fail. Report the message, the command line and the output of \
`fast-gate --version` to the fast-gate maintainers, then run the command again.",
    next: Some("fast-gate --version"),
};

pub const INTERNAL: Code = Code {
    id: "FG1999",
    exit: ExitClass::CouldNotRun,
    title: "fast-gate hit an internal error",
    explain: "fast-gate reached a state its code does not expect. This is a bug in fast-gate, not a \
result of your checks, and nothing it was asked to check is known to pass. Report the message, the \
command line and the output of `fast-gate --version` to the fast-gate maintainers, then run the \
command again.",
    next: Some("fast-gate --version"),
};

pub const ALL: &[&Code] = &[
    &USAGE,
    &UNKNOWN_COMMAND,
    &UNKNOWN_FLAG,
    &UNKNOWN_TOPIC,
    &UNKNOWN_CODE,
    &MISSING_COMMAND,
    &NO_SCHEMA,
    &OUTPUT,
    &CURRENT_DIR,
    &NOT_JSON,
    &DOCTOR_FIX,
    &BUILDS_PRUNE,
    &NO_TERMINAL,
    &TERMINAL,
    &PANIC,
    &INTERNAL,
];
