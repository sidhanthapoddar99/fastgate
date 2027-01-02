//! Codes for the home area: `FG5000` to `FG5999`. Add each new code to `ALL`.

use crate::{Code, ExitClass};

pub const EMPTY_HOME: Code = Code {
    id: "FG5001",
    exit: ExitClass::Usage,
    title: "FASTGATE_HOME is set but empty",
    explain: "`FASTGATE_HOME` moves the home, the folder every fastgate process on the machine shares. \
It is set to nothing, which is most often a variable a script meant to fill, so fastgate does not \
guess between the default and some other folder. Set it to a folder only you use, \
such as `FASTGATE_HOME=$HOME/.fastgate-ci`, or unset it to use `~/.fastgate`.",
    next: Some("fastgate help home-folder"),
};

pub const NO_HOME: Code = Code {
    id: "FG5002",
    exit: ExitClass::Usage,
    title: "no home folder could be found",
    explain: "fastgate keeps its home in `$FASTGATE_HOME`, else in `$HOME/.fastgate`. `FASTGATE_HOME` \
is unset, and `HOME` is relative or no home folder is known for this user, so there is no place to \
keep shared state. Set `FASTGATE_HOME` to an absolute path.",
    next: Some("fastgate help home-folder"),
};

pub const RELATIVE_HOME: Code = Code {
    id: "FG5009",
    exit: ExitClass::Usage,
    title: "FASTGATE_HOME is not an absolute path",
    explain: "Every fastgate process on the machine must find the same home. A relative \
`FASTGATE_HOME` would name a different folder from each start folder and split the cache and the \
reserve between them, so it is refused. A value starting with `~` is refused too: a shell expands \
`~` only at the start of an unquoted word, so this one reached fastgate unexpanded. Write the full \
path, such as `FASTGATE_HOME=$HOME/.fastgate-ci`.",
    next: Some("fastgate help home-folder"),
};

pub const UNKNOWN_STATE: Code = Code {
    id: "FG5013",
    exit: ExitClass::CouldNotRun,
    title: "the home holds state but no VERSION",
    explain: "A home with no `VERSION` is new only when it is empty or holds just `fastgate.yaml`. \
This one holds other entries, so it was written by something fastgate cannot identify, or its \
`VERSION` was lost, and fastgate does not guess the format. It writes nothing there. To keep \
working, point `FASTGATE_HOME` at a fresh folder; to repair the home, restore a `VERSION` that \
names the format it was written in.",
    next: Some("fastgate help home-folder"),
};

pub const OPEN_TO_OTHERS: Code = Code {
    id: "FG5014",
    exit: ExitClass::CouldNotRun,
    title: "other users can read or write the home",
    explain: "The home holds logs, run records and the store, which can name private paths and \
output. fastgate creates it readable by its owner only (mode 0700). This one gives other users \
access, so they can read it or, worse, change what fastgate trusts. Run \
`chmod -R go-rwx` on the home folder.",
    next: Some("fastgate help home-folder"),
};

pub const NEWER_HOME: Code = Code {
    id: "FG5003",
    exit: ExitClass::CouldNotRun,
    title: "the home needs a newer fastgate",
    explain: "The home's `VERSION` names two formats: the one it was written in and the oldest that can \
still use it. A newer fastgate made a change this one cannot follow, so the oldest usable format is \
newer than this fastgate, and it writes nothing there. Use the newer fastgate. A home written in a \
newer format that this one can still use opens normally: a newer fastgate changes only by adding.",
    next: Some("fastgate --version"),
};

pub const BAD_VERSION_FILE: Code = Code {
    id: "FG5004",
    exit: ExitClass::CouldNotRun,
    title: "the home's VERSION file is not valid",
    explain: "`VERSION` holds two positive whole numbers separated by one space, the format the home \
was written in and the oldest format that can still use it, and at most one newline; the second is \
never larger than the first. This one holds something else, so fastgate cannot tell which format the home is in, and it writes \
nothing there. To keep working while you look into it, point `FASTGATE_HOME` at a fresh folder. To \
repair the home, restore a `VERSION` that names the format the home was written in; \
`fastgate home status` shows the format this fastgate writes.",
    next: Some("fastgate help home-folder"),
};

pub const VERSION_NOT_FILE: Code = Code {
    id: "FG5007",
    exit: ExitClass::CouldNotRun,
    title: "the home's VERSION is not a regular file",
    explain: "`VERSION` must be a plain file in the home. It is a link, a folder, a pipe or a device, \
so fastgate does not read it: a link could point anywhere, and a pipe could block. It writes nothing \
to the home. Point `FASTGATE_HOME` at a fresh folder to keep working, and replace the entry with a \
plain file that names the home's format.",
    next: Some("fastgate help home-folder"),
};

pub const HOME_IO: Code = Code {
    id: "FG5005",
    exit: ExitClass::CouldNotRun,
    title: "the home could not be read or written",
    explain: "A file or folder in the home could not be created, read or replaced. The message names \
the path and the operating system's reason, such as a full disk or a missing permission. Whatever \
needed that file did not run.",
    next: Some("fastgate help home-folder"),
};

pub const BAD_PROJECT_ID: Code = Code {
    id: "FG5006",
    exit: ExitClass::Usage,
    title: "a project ID is not valid",
    explain: "A project ID names the project's folders in the home, `cache/<id>/` and `runs/<id>/`. It \
is 1 to 64 ASCII letters, digits, `-`, `_` and `.`, starts with a letter or a digit, and is not `.` or \
`..`, so it is one folder name on every system.",
    next: Some("fastgate help home-folder"),
};

pub const WRONG_KIND: Code = Code {
    id: "FG5008",
    exit: ExitClass::CouldNotRun,
    title: "a home entry is not what the layout says",
    explain: "Each entry in the home is a file or a folder, as `fastgate help home-folder` lists. This one \
is the other kind, or a link that points nowhere, so its owner cannot use it, and fastgate does not \
guess. Point `FASTGATE_HOME` at a fresh folder to keep working, and move the entry aside to repair \
the home. A folder below the home may not be a link, because clearing it could then reach files that \
are not fastgate's. To keep a large folder such as `cache` on another disk, move the whole home there \
and set `FASTGATE_HOME`, or mount a folder of that disk in its place.",
    next: Some("fastgate help home-folder"),
};

pub const PROJECT_CLASH: Code = Code {
    id: "FG5015",
    exit: ExitClass::CouldNotRun,
    title: "two projects claim one folder in the home",
    explain: "Each project's folder in the home records the project ID that made it, in \
`.project-id`. This folder records a different ID, so two projects would mix their cached results \
and run records, and fastgate writes nothing there. Give one of the projects an `id` of its own in \
its `.fastgate/fastgate.yaml`, or move the folder aside if it is left from a project that is gone.",
    next: Some("fastgate help home-folder"),
};

pub const STORE_OPEN: Code = Code {
    id: "FG5010",
    exit: ExitClass::CouldNotRun,
    title: "the store could not be opened",
    explain: "The store, `store-v<N>.sqlite` in the home, could not be opened or set up, for example \
because the disk is full, the file is not an SQLite database, it is not a regular file, or another \
process held its lock past the wait. No rows were read or written; a setup step that failed was rolled \
back whole, and the next open tries it again.",
    next: Some("fastgate help home-folder"),
};

pub const NEWER_STORE: Code = Code {
    id: "FG5011",
    exit: ExitClass::CouldNotRun,
    title: "the store was written by a newer fastgate",
    explain: "The store records two schema numbers: the one it was written in and the oldest that can \
still use it. A newer schema that only added is used as it is, for everything but the removal of a \
project. The cause says which of two cases this is. When it names a schema that the store needs, the \
store's oldest usable schema is newer than this fastgate, so it writes nothing to it and leaves its \
files as they were. When it names what a newer fastgate added, the command was a removal, and this \
fastgate cannot tell what the added tables hold of the project. Then it takes nothing away: the \
project stays whole, a removal that was stopped earlier stays unfinished, and runs go on as before. \
Use the newer fastgate in both cases.",
    next: Some("fastgate help home-folder"),
};

pub const STORE_WRITE: Code = Code {
    id: "FG5012",
    exit: ExitClass::CouldNotRun,
    title: "a write to the store failed",
    explain: "A batch of writes to the store, `store-v<N>.sqlite` in the home, failed and was rolled \
back whole, so the store holds none of it. The message names SQLite's reason. A lock held past the \
wait means many processes wrote at once; run the command again. When there is no storage space, free \
some room on the disk of the home. Any other reason is a fault in the \
store, which `fastgate home status` describes. A run with no start time after 1970 is refused \
before the batch, because history is ordered by its start; check the machine's clock.",
    next: Some("fastgate home status"),
};

pub const STORE_NOT_SET_UP: Code = Code {
    id: "FG5016",
    exit: ExitClass::CouldNotRun,
    title: "the store is not set up yet",
    explain: "The store file exists but holds no schema yet: a fastgate is setting it up now, or one \
was stopped before its first step committed. Nothing was read. The next fastgate that opens the store \
to write sets it up.",
    next: Some("fastgate home status"),
};

pub const NOT_DURABLE: Code = Code {
    id: "FG5017",
    exit: ExitClass::CouldNotRun,
    title: "a write may not survive a power cut",
    explain: "fastgate wrote a file or made a folder in the home, and every process sees it, but \
flushing the folder that holds it failed, or another process made it and may not have flushed it yet. \
If the machine loses power before the system writes it out, the entry may be missing after a restart. \
Nothing needs doing now; the next run makes it again if it is missing.",
    next: Some("fastgate help home-folder"),
};

pub const TUI_SETTINGS: Code = Code {
    id: "FG5018",
    exit: ExitClass::Usage,
    title: "the live view's settings file cannot be used",
    explain: "The live view keeps its own settings, such as its colour theme, in `tui.toml` in \
fastgate's home, apart from `fastgate.yaml`, so fastgate versions without the view never read \
them. This file is not a regular file, is too long, is not UTF-8, does not parse, or holds a theme \
that is not a string. Nothing was changed, and the view draws its default theme. Fix the file, or \
move it aside, then save a theme again.",
    next: Some("fastgate tui theme"),
};

pub const TIMINGS_OMITTED: Code = Code {
    id: "FG5019",
    exit: ExitClass::CouldNotRun,
    title: "timing history was omitted",
    explain: "The timing rows for a target did not fit in the worker's report or the coordinator's \
combined timing budget. The verdict still uses the worker's report. No target or case timing rows \
were saved for the named target.",
    next: Some("fastgate status"),
};

pub const VULNERABILITY_LISTS: Code = Code {
    id: "FG5020",
    exit: ExitClass::CouldNotRun,
    title: "the lists of known vulnerabilities could not be used",
    explain: "fastgate keeps a copy of OSV's public lists in `vulnerabilities/` in its home and \
checks every project's lockfiles against it. The copy could not be opened, read or written, or it \
does not name the advisory asked for; the cause says which. Nothing is known about the project's \
packages then, and no whole run with a `fail-on` passes. `fastgate vulnerabilities refresh` reads the \
lists again; add `--clear` to start over when the copy itself is broken.",
    next: Some("fastgate vulnerabilities refresh"),
};

pub const VULNERABILITIES_UNKNOWN: Code = Code {
    id: "FG5021",
    exit: ExitClass::CouldNotRun,
    title: "not everything could be checked for known vulnerabilities",
    explain: "A list of known vulnerabilities was never read on this machine or is too old, a \
lockfile could not be read, a manifest names packages and has no lockfile, or a finding cannot be \
judged. Nobody knows then whether the project is affected, so this never counts as a pass. Each \
line names what settles it: read the lists with `fastgate vulnerabilities refresh`, repair or \
commit the lockfile, leave the file out with `exclude`, or accept the advisory by its ID.",
    next: Some("fastgate vulnerabilities"),
};

pub const VULNERABLE: Code = Code {
    id: "FG5022",
    exit: ExitClass::Failed,
    title: "a package has a vulnerability the project calls red",
    explain: "The project's `fail-on` names the least severity that fails it, and a package in one \
of its lockfiles has a known vulnerability that is as bad or worse. Each line names the package, \
the advisory and the first version without it. Move to that version and commit the lockfile. Where \
that is not possible yet, accept the advisory for a time with a reason and an end date in \
`vulnerabilities.accept` in `.fastgate/fastgate.yaml`.",
    next: Some("fastgate vulnerabilities"),
};

pub const ALL: &[&Code] = &[
    &EMPTY_HOME,
    &RELATIVE_HOME,
    &UNKNOWN_STATE,
    &OPEN_TO_OTHERS,
    &NO_HOME,
    &NEWER_HOME,
    &BAD_VERSION_FILE,
    &VERSION_NOT_FILE,
    &HOME_IO,
    &BAD_PROJECT_ID,
    &WRONG_KIND,
    &PROJECT_CLASH,
    &STORE_OPEN,
    &NEWER_STORE,
    &STORE_WRITE,
    &STORE_NOT_SET_UP,
    &NOT_DURABLE,
    &TUI_SETTINGS,
    &TIMINGS_OMITTED,
    &VULNERABILITY_LISTS,
    &VULNERABILITIES_UNKNOWN,
    &VULNERABLE,
];
