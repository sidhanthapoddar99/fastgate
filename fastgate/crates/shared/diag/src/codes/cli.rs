//! Codes for the command line itself: `FG1000` to `FG1999`.

use crate::{Code, ExitClass};

pub const USAGE: Code = Code {
    id: "FG1001",
    exit: ExitClass::Usage,
    title: "the command line is wrong",
    explain: "A flag is missing its value, a required argument is missing, a value is not one the flag \
accepts, two flags conflict, or there are more arguments than the command takes. The message names \
the problem and its notes keep the parser's details, such as the allowed values; the command's own \
help lists every flag with its default and an example.\n\nExample: `fastgate explain` takes one \
code, so `fastgate explain FG1001 FG1002` fails with this code.",
    next: Some("fastgate --help"),
};

pub const UNKNOWN_COMMAND: Code = Code {
    id: "FG1002",
    exit: ExitClass::Usage,
    title: "no command has this name",
    explain: "The word after `fastgate`, or after a command that has subcommands, is not a command. \
When a command with a close name exists, the message names it. `fastgate --help` lists every \
command in groups.\n\nExample: `fastgate explian FG1001` suggests `fastgate explain`.",
    next: Some("fastgate --help"),
};

pub const UNKNOWN_FLAG: Code = Code {
    id: "FG1003",
    exit: ExitClass::Usage,
    title: "the command has no flag with this name",
    explain: "The flag is not one this command takes. When a flag with a close name exists, the message \
names it. `fastgate <command> --help` lists every flag the command takes.\n\nExample: \
`fastgate help --jsn` suggests `--json`. A word that does not start with `-` and that the command \
has no place for is FG1001.",
    next: Some("fastgate --help"),
};

pub const UNKNOWN_TOPIC: Code = Code {
    id: "FG1004",
    exit: ExitClass::Usage,
    title: "no help topic or command has this name",
    explain: "`fastgate help <name>` takes a topic, such as `config-files` or `exit-codes`, or a command, \
such as `explain`. `fastgate help` with no name lists the topics and the commands.\n\nExample: \
`fastgate help exit-code` suggests `exit-codes`.",
    next: Some("fastgate help"),
};

pub const UNKNOWN_CODE: Code = Code {
    id: "FG1005",
    exit: ExitClass::Usage,
    title: "no error code has this id",
    explain: "`fastgate explain <code>` takes a code fastgate prints, such as `FG1001`: `FG` and four \
digits. `fastgate explain` with no code lists every code with its title. A code that only an older \
version printed is retired: its id is never given to another problem, and `fastgate explain` of that \
version still tells what it means.",
    next: Some("fastgate explain"),
};

pub const MISSING_COMMAND: Code = Code {
    id: "FG1006",
    exit: ExitClass::Usage,
    title: "a command is missing",
    explain: "`fastgate` alone, or a command that groups subcommands, does nothing by itself. The \
message's notes list the commands or subcommands that fit, and the hint names the help that \
describes them. A hook that runs fastgate with an empty command line fails here, with exit 2, \
rather than passing.\n\nExample: `fastgate home` needs one of its subcommands, such as \
`fastgate home status`.",
    next: Some("fastgate --help"),
};

pub const NO_SCHEMA: Code = Code {
    id: "FG1007",
    exit: ExitClass::Usage,
    title: "this command has no JSON output to describe",
    explain: "`fastgate schema <command>` prints the JSON Schema of a command's `--json` document. A \
command that only groups subcommands has no document of its own; ask for one of its subcommands. \
`fastgate schema` with no command lists every command that has a schema.",
    next: Some("fastgate schema"),
};

pub const OUTPUT: Code = Code {
    id: "FG1010",
    exit: ExitClass::CouldNotRun,
    title: "fastgate could not write its output",
    explain: "Writing to stdout failed for a reason other than a closed pipe, such as a full disk. The \
result was not delivered, so nothing it reported is known. A reader that closes the pipe early, such \
as `head`, is not an error. Free the space or fix where the output goes, then run the command again; \
`fastgate --version` shows whether fastgate can write at all.",
    next: Some("fastgate --version"),
};

pub const CURRENT_DIR: Code = Code {
    id: "FG1011",
    exit: ExitClass::CouldNotRun,
    title: "the current folder could not be read",
    explain: "fastgate finds the project from the current folder. The folder no longer exists or cannot be \
read, so no project can be found. `pwd -P` shows whether the folder still exists; change to the \
project's folder and run the command again.",
    next: Some("pwd -P"),
};

pub const NOT_JSON: Code = Code {
    id: "FG1012",
    exit: ExitClass::CouldNotRun,
    title: "a value cannot be written as JSON",
    explain: "The command's result holds a value JSON cannot carry, such as a file path that is not \
UTF-8. fastgate does not change the value to fit, because a reader would then act on a path that \
does not exist. The text form, without --json, shows the value.\n\nExample: a home at a path \
with bytes that are not UTF-8 makes `fastgate home status --json` fail with this code, while \
`fastgate home status` prints the path.",
    next: Some("fastgate help json"),
};

pub const DOCTOR_FIX: Code = Code {
    id: "FG1013",
    exit: ExitClass::CouldNotRun,
    title: "doctor could not complete a requested repair",
    explain: "The machine repair stopped. Its cause names the system command or step. Read the \
proposal and inspect the current setting before running the repair again.",
    next: Some("fastgate doctor"),
};

pub const NO_TERMINAL: Code = Code {
    id: "FG1015",
    exit: ExitClass::CouldNotRun,
    title: "the live view needs a terminal",
    explain: "`fastgate tui` draws a full-screen view, which needs stdin and stdout to be a \
terminal. An agent, a pipe or a script gets this error instead of a screen it cannot leave. \
`fastgate status --machine --json` gives the same numbers as one document.",
    next: Some("fastgate status --machine"),
};

pub const TERMINAL: Code = Code {
    id: "FG1016",
    exit: ExitClass::CouldNotRun,
    title: "the terminal could not be used",
    explain: "The live view could not set up, draw on or read the terminal. The cause names the \
step. The terminal is restored before fastgate exits.",
    next: Some("fastgate status --machine"),
};

pub const PANIC: Code = Code {
    id: "FG1900",
    exit: ExitClass::Crashed,
    title: "fastgate crashed",
    explain: "fastgate hit a bug and stopped. The process exits 70, never 1, so a crash is never read \
as a failing check, and never 101, so it is never read as a cargo failure. Nothing it was asked to \
check is known to pass or fail. Report the message, the command line and the output of \
`fastgate --version` to the fastgate maintainers, then run the command again.",
    next: Some("fastgate --version"),
};

pub const INTERNAL: Code = Code {
    id: "FG1999",
    exit: ExitClass::CouldNotRun,
    title: "fastgate hit an internal error",
    explain: "fastgate reached a state its code does not expect. This is a bug in fastgate, not a \
result of your checks, and nothing it was asked to check is known to pass. Report the message, the \
command line and the output of `fastgate --version` to the fastgate maintainers, then run the \
command again.",
    next: Some("fastgate --version"),
};

pub const WEAKENED_TEST: Code = Code {
    id: "FG1017",
    exit: ExitClass::Failed,
    title: "the diff weakens a check",
    explain: "The diff adds a test exclusion or relaxes a numeric bound. Inspect the reported line and restore the check or its bound.",
    next: Some("git diff HEAD"),
};

pub const PATCH_CHURN: Code = Code {
    id: "FG1018",
    exit: ExitClass::Failed,
    title: "repeated fixes without a line-count reduction",
    explain: "Five or more fix or revert commits touched this folder in 24 hours and their tracked text lines did not decrease.",
    next: Some("git log --since=yesterday --stat"),
};

pub const REPORT_NO_RUN: Code = Code {
    id: "FG1019",
    exit: ExitClass::Usage,
    title: "the run a report names is not there",
    explain: "`fastgate report draft --run <id>` names a run that this checkout's retained run \
history does not hold, so the report would describe a run nobody can see. Run IDs are in the \
first line of `fastgate last`; without `--run`, the draft takes the last run in this checkout.\n\n\
Example: `fastgate report draft --title t --what w --run 1-1` when no run 1-1 was kept.",
    next: Some("fastgate last"),
};

pub const REPORT_NOT_A_REPORT: Code = Code {
    id: "FG1020",
    exit: ExitClass::Usage,
    title: "the file is not a report",
    explain: "`fastgate report send <file>` sends a report that `fastgate report draft` wrote: a \
readable UTF-8 file whose first line is `# ` and the issue's title. The named file is missing, \
unreadable, or its first line is no title, so nothing was sent.\n\n\
Example: `fastgate report send notes.txt` for a file that starts with plain text.",
    next: Some("fastgate report draft --help"),
};

pub const REPORT_TOO_LONG: Code = Code {
    id: "FG1021",
    exit: ExitClass::Usage,
    title: "the report is longer than an issue may be",
    explain: "GitHub takes at most 65,536 characters in an issue's body, and the report is \
longer, so nothing was sent. Shorten its longest section, such as the run's output, read it \
again, and send it again.",
    next: Some("fastgate report send --help"),
};

pub const REPORT_NOT_CONFIRMED: Code = Code {
    id: "FG1022",
    exit: ExitClass::Usage,
    title: "a report is sent only after a yes",
    explain: "`fastgate report send` posts to a public issue tracker, which cannot be taken back, \
so it asks first on a terminal. With no terminal to ask on, or with `--json`, it sends only \
with `--yes`, which an agent passes after the person has read the file and said yes.",
    next: Some("fastgate report send --help"),
};

pub const REPORT_NOT_SENT: Code = Code {
    id: "FG1023",
    exit: ExitClass::CouldNotRun,
    title: "gh could not create the issue",
    explain: "`gh issue create` failed or did not answer in time, so the report may not be on \
GitHub. gh's own words follow. A call that timed out may still have created the issue: look at \
fastgate's open issues on GitHub before sending it again.",
    next: Some("fastgate report send --help"),
};

pub const UNINSTALL_NOT_CONFIRMED: Code = Code {
    id: "FG1024",
    exit: ExitClass::Usage,
    title: "fastgate is uninstalled only after a yes",
    explain: "`fastgate uninstall` deletes fastgate's home, its queue and its scratch folders, and \
the program itself, which cannot be taken back, so it asks first on a terminal. With no terminal \
to ask on, or with `--json`, it removes nothing without `--yes`, which an agent passes after the \
person has read the list and said yes.",
    next: Some("fastgate uninstall --dry-run"),
};

pub const UNINSTALL_RUN_ACTIVE: Code = Code {
    id: "FG1025",
    exit: ExitClass::CouldNotRun,
    title: "a fastgate run is active on this machine",
    explain: "A run holds or waits for a share of this machine, or the queue holds an entry whose \
state cannot be read, which may be a run. Removing fastgate now would pull its files from under \
it, so nothing was removed. Wait for the runs that `fastgate queue` shows to end, or cancel them, \
then uninstall again. A service that a resource prepared for later runs stops it too, because the \
queue holds the only record of it: `fastgate resources gc` releases it.",
    next: Some("fastgate queue"),
};

pub const UNINSTALL_INCOMPLETE: Code = Code {
    id: "FG1026",
    exit: ExitClass::CouldNotRun,
    title: "uninstall could not list or remove everything",
    explain: "A folder fastgate keeps could not be found, read or removed, often for lack of \
permission or because a folder is a mount. The cause names the path and the system's error. What \
could be removed is gone; the program stays, so `fastgate uninstall` can run again once the cause \
is fixed.",
    next: Some("fastgate uninstall --dry-run"),
};

pub const UPDATE_NO_RELEASE: Code = Code {
    id: "FG1027",
    exit: ExitClass::CouldNotRun,
    title: "there is no such release for this system",
    explain: "`fastgate update` found no release of the version asked for, or none with a file for \
this system. Releases are built for Linux with glibc, macOS and Windows, each on x86_64 and arm64. \
A release can lack a system whose build failed. Without a version, the newest release that has a \
file is taken; `fastgate update 0.3.2` asks for one release. The installed program is as it was.",
    next: Some("fastgate update --check"),
};

pub const UPDATE_UNREADABLE: Code = Code {
    id: "FG1028",
    exit: ExitClass::CouldNotRun,
    title: "the releases could not be read",
    explain: "`curl`, which fetches fastgate's releases from GitHub, or from the place \
`FASTGATE_RELEASES` names, could not start or gave an error; the cause has its words. Check the \
network and any proxy, then try again. GitHub limits how often an address may ask for its list of \
releases; with `GITHUB_TOKEN` set it allows more. The installed program is as it was.",
    next: Some("fastgate update --check"),
};

pub const UPDATE_MISMATCH: Code = Code {
    id: "FG1029",
    exit: ExitClass::CouldNotRun,
    title: "the download is not the program the release names",
    explain: "The file's SHA-256 is not the one in the release's SHA256SUMS, it did not unpack, or \
the program in it does not start here or says another version. It was deleted, and the installed \
program is as it was. A broken download passes when it is tried again; one that keeps failing may \
be a file somebody changed, so do not install it by hand.",
    next: Some("fastgate update"),
};

pub const UPDATE_RUN_ACTIVE: Code = Code {
    id: "FG1030",
    exit: ExitClass::CouldNotRun,
    title: "a fastgate run is active, so it was not updated",
    explain: "A run holds or waits for a share of this machine, or the queue holds an entry whose \
state cannot be read, which may be a run. A run starts fastgate again for its parts, and two \
versions in one run could disagree, so nothing was replaced. Wait for the runs that `fastgate \
queue` shows to end, then update again.",
    next: Some("fastgate queue"),
};

pub const UPDATE_NOT_PLACED: Code = Code {
    id: "FG1031",
    exit: ExitClass::CouldNotRun,
    title: "the installed program could not be replaced",
    explain: "fastgate updates the program where it is installed. Its folder could not be written \
to, another update is at work there, or this is a development build, which belongs to its \
checkout. The cause says which. A program that a package manager or an administrator installed is \
updated the same way it was installed. To use a release in place of a development build, install \
one with `install.sh`. The installed program is as it was.",
    next: Some("fastgate update --help"),
};

pub const EXPORT_FAILED: Code = Code {
    id: "FG1032",
    exit: ExitClass::CouldNotRun,
    title: "the export could not be written",
    explain: "`fastgate export` found no folder to write in, or its zip or the store could not be \
written or read. The cause names the folder or the file. A half-written zip is removed, so no zip \
is better than a broken one. Give a folder that can be written to with `--to`, or free space \
where the zip goes.",
    next: Some("fastgate export --help"),
};

pub const RUN_NOT_NAMED: Code = Code {
    id: "FG1033",
    exit: ExitClass::Usage,
    title: "the ID names no one kept run",
    explain: "A run is named by its ID, which `fastgate tui` shows in the details of a run and \
`fastgate last --json` holds as `short_id`: all 12 characters, or at least the first 6 when only \
one run fits. The run's internal ID and the name of its log folder work too. No kept run fits the \
ID that was given, a run of another project does, or more than one does, and then the notes list \
them, so give more of its characters. A run is kept for as many days as `retention.history-days` \
in `~/.fastgate/fastgate.yaml` says, by default 90.\n\nExample: `fastgate analyze run 4f2a9c` when \
two runs have an ID that starts with 4f2a9c.",
    next: Some("fastgate last --json"),
};

pub const PROJECT_NOT_ONE: Code = Code {
    id: "FG1034",
    exit: ExitClass::Usage,
    title: "the name means no one project",
    explain: "`fastgate projects remove` takes a project's ID, or its name without the hash that \
most IDs end with, when only one project has that name. fastgate keeps nothing of the project that \
was named, or several projects have the name, and then the notes list their IDs, so give one of \
them. Nothing was removed.",
    next: Some("fastgate projects"),
};

pub const PROJECT_ACTIVE: Code = Code {
    id: "FG1035",
    exit: ExitClass::CouldNotRun,
    title: "a project that is in use can not be removed",
    explain: "A run or a kept service of the project is alive, or a command writes its log, so its \
files are in use. An entry of the queue that can not be read counts too, because it may be a run of \
any project, and so does another command that removes projects at the same time. Nothing of the \
project was removed. Wait for what `fastgate queue` shows to end, stop a kept service with \
`fastgate resources gc`, and give the command again.",
    next: Some("fastgate queue"),
};

pub const PROJECT_LEFT: Code = Code {
    id: "FG1036",
    exit: ExitClass::CouldNotRun,
    title: "a project could not be removed whole",
    explain: "A file or a row that fastgate keeps of the project could not be deleted, often for \
lack of permission or because the store was busy. The cause names it. What was removed is gone, and \
the rest stays listed. Once the cause is fixed, the next `fastgate projects remove` with `--apply` \
finishes this removal too.",
    next: Some("fastgate projects"),
};

pub const INSPECT_FAILED: Code = Code {
    id: "FG1037",
    exit: ExitClass::Failed,
    title: "a project rule failed or matched nothing",
    explain: "Run `fastgate inspect` to see what the rule checked. If it matched nothing, \
correct its paths or remove the rule. Otherwise repair the problem or add the path under \
`except` with a reason for the exception.",
    next: Some("fastgate inspect"),
};

pub const INSPECT_INCOMPLETE: Code = Code {
    id: "FG1038",
    exit: ExitClass::CouldNotRun,
    title: "the inspection could not check everything",
    explain: "Run `fastgate inspect` to see which files and rules could not be checked. \
Restore access to the data, fix its format or supply the required path, then run it again.",
    next: Some("fastgate inspect"),
};

pub const MOVED_COMMAND: Code = Code {
    id: "FG1039",
    exit: ExitClass::Usage,
    title: "this command is a part of `fastgate run` now",
    explain: "`fastgate run` checks the whole project: lint, types, tests and the project's own \
checks. So `fastgate gate`, `fastgate lint` and `fastgate typecheck` are gone. They check nothing and \
end with exit 2, so that no script stays green without a check. The error gives the same call in its \
new form, with your own options, so type that one and change the script.\n\n\
`fastgate gate` is `fastgate run --delta HEAD`, which takes the uncommitted changes. `fastgate gate \
--delta main` is `fastgate run --delta main`, and `fastgate gate --all` is `fastgate run`. \
`--test-all` is `--only tests`, `--test-target <name>` is the name alone, and `--git <name>` is \
`--worktree <name>`. `fastgate lint` is `fastgate run --only lint --delta HEAD`, `fastgate lint \
api.lint` is `fastgate run api.lint`, and `fastgate typecheck` takes `--only types` in the same way.",
    next: Some("fastgate run --help"),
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
    &NO_TERMINAL,
    &TERMINAL,
    &WEAKENED_TEST,
    &PATCH_CHURN,
    &REPORT_NO_RUN,
    &REPORT_NOT_A_REPORT,
    &REPORT_TOO_LONG,
    &REPORT_NOT_CONFIRMED,
    &REPORT_NOT_SENT,
    &UNINSTALL_NOT_CONFIRMED,
    &UNINSTALL_RUN_ACTIVE,
    &UNINSTALL_INCOMPLETE,
    &UPDATE_NO_RELEASE,
    &UPDATE_UNREADABLE,
    &UPDATE_MISMATCH,
    &UPDATE_RUN_ACTIVE,
    &UPDATE_NOT_PLACED,
    &EXPORT_FAILED,
    &RUN_NOT_NAMED,
    &PROJECT_NOT_ONE,
    &PROJECT_ACTIVE,
    &PROJECT_LEFT,
    &INSPECT_FAILED,
    &INSPECT_INCOMPLETE,
    &MOVED_COMMAND,
    &PANIC,
    &INTERNAL,
];
