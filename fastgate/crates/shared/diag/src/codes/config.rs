//! Codes for the config area: `FG2000` to `FG2999`. Add each new code to `ALL`.
//!
//! Every config error exits 2, because the fix is an edit to a file, a variable or a flag.

use crate::{Code, ExitClass};

pub const NOT_FOUND: Code = Code {
    id: "FG2001",
    exit: ExitClass::Usage,
    title: "no fastgate.toml was found",
    explain: "fastgate looks for `fastgate.toml` in the current folder and each folder above it, or reads \
the file `--config <path>` or `FASTGATE_CONFIG` names. The folder that holds it is the project root, the \
root of every path in it. `fastgate init` writes one from the project's manifests, and `fastgate init \
--print` shows it first. No command runs on a guessed config.\n\nWhen the project is in another folder, name \
it: `fastgate --dir <folder>` runs there, and `fastgate --worktree <name>` runs in the worktree with that \
branch or folder name.",
    next: Some("fastgate help config-files"),
};

pub const UNREADABLE: Code = Code {
    id: "FG2002",
    exit: ExitClass::Usage,
    title: "a config file could not be read",
    explain: "fastgate found a config file but could not use it. The message names the file and why it \
could not be read, such as a filesystem error, unsupported filename, invalid UTF-8 or a file too \
long to read whole.",
    next: Some("fastgate help config-files"),
};

pub const TOML_SYNTAX: Code = Code {
    id: "FG2003",
    exit: ExitClass::Usage,
    title: "a config file is not valid TOML",
    explain: "The file does not parse as TOML 1.1. The location points at the first place the parser \
could not read. Nothing in the file is used until it parses.",
    next: Some("fastgate check"),
};

pub const JSON_SYNTAX: Code = Code {
    id: "FG2004",
    exit: ExitClass::Usage,
    title: "fastgate.extra.json is not valid JSON",
    explain: "The extra JSON file must be plain JSON: no comments, no trailing commas and no repeated \
keys. The location points at the first place the parser could not read.",
    next: Some("fastgate check"),
};

pub const UNKNOWN_KEY: Code = Code {
    id: "FG2010",
    exit: ExitClass::Usage,
    title: "a config key is unknown",
    explain: "Every key in a config file must be one fastgate reads, because a misspelt key would \
otherwise be ignored and its setting silently lost. The message lists the keys allowed at that place. \
`fastgate config explain <key>` describes each one.",
    next: Some("fastgate help config-files"),
};

pub const WRONG_TYPE: Code = Code {
    id: "FG2011",
    exit: ExitClass::Usage,
    title: "a config value has the wrong type",
    explain: "The value is a different kind of value from the one the key takes, such as a string where \
a list of strings belongs. The message names both.",
    next: Some("fastgate help config-files"),
};

pub const MISSING_KEY: Code = Code {
    id: "FG2012",
    exit: ExitClass::Usage,
    title: "a required config key is missing",
    explain: "The table needs this key and has no default for it, such as `paths` in a `[[rule]]` or \
`runner` in a target. The location points at the table.",
    next: Some("fastgate help config-files"),
};

pub const BAD_VALUE: Code = Code {
    id: "FG2013",
    exit: ExitClass::Usage,
    title: "a config value is not allowed",
    explain: "The value has the right type but is not one the key accepts, such as an unknown `rung` or \
an empty list where at least one entry is needed. The message lists the allowed values when there is \
a fixed set.",
    next: Some("fastgate help config-files"),
};

pub const BAD_DURATION: Code = Code {
    id: "FG2014",
    exit: ExitClass::Usage,
    title: "a duration is not valid",
    explain: "A duration is one or more whole numbers, each with a unit: `ms`, `s`, `m` or `h`, such as \
`30s`, `500ms` or `1m30s`. It must be more than zero.",
    next: Some("fastgate help config-files"),
};

pub const RULE_ACTION: Code = Code {
    id: "FG2015",
    exit: ExitClass::Usage,
    title: "a rule needs exactly one of `owner` and `ignore`",
    explain: "A `[[rule]]` says what a matching path does: `owner = \"<name>\"` gives it to a target or a \
group, `ignore = true` says no check reads it. A rule with both, or with neither, does not say which.",
    next: Some("fastgate help config-files"),
};

pub const GROUP_EDGES: Code = Code {
    id: "FG2016",
    exit: ExitClass::Usage,
    title: "a group needs exactly one of `reaches` and `selects`",
    explain: "A group either reaches names, which selection follows until nothing new is added, or \
selects targets directly, which it does not follow further. A group with both, or with neither, does \
not say which.",
    next: Some("fastgate help config-files"),
};

pub const BAD_INCLUDE: Code = Code {
    id: "FG2017",
    exit: ExitClass::Usage,
    title: "an include is not valid",
    explain: "`general.include` lists paths and globs such as `fastgate.d/*.toml`. Relative globs stay \
in the project. An explicit absolute or home-prefixed folder can hold external parts, and a link may \
not leave the include's root. A literal path must name a file. Parts merge in path order.",
    next: Some("fastgate help config-files"),
};

pub const NOT_IN_INCLUDE: Code = Code {
    id: "FG2018",
    exit: ExitClass::Usage,
    title: "this key is not allowed in this config file",
    explain: "Each config key belongs to specific files: `general.min-version`, `general.id`, and \
`general.include` belong only in `fastgate.toml`; `config-dir` belongs in `fastgate.toml` or \
`fastgate.local.toml`. The global `fastgate.toml` owns `[ram]`, `[reserve]`, `[db]` and \
all of `[retention]` except `max-pass-bytes`. Rules, steps and groups belong in project files, a \
boundary and its targets in `.fastgate/boundaries/<name>.toml`, and the paths every boundary leaves out in \
`.fastignore`.",
    next: Some("fastgate help config-files"),
};

pub const SET_TWICE: Code = Code {
    id: "FG2019",
    exit: ExitClass::Usage,
    title: "a key is set in two project files",
    explain: "The project file and its includes are one config split into parts, so each key is set in \
one of them only; which one should win is not written down. `[[rule]]` lists are the exception: they \
join, the project file's rules first. To override a value on purpose, use `fastgate.extra.json`, \
the checkout-local `fastgate.local.toml`, a `FASTGATE_*` variable or a flag.",
    next: Some("fastgate help config-files"),
};

pub const BAD_NAME: Code = Code {
    id: "FG2020",
    exit: ExitClass::Usage,
    title: "a target or group name is not valid",
    explain: "A target or group name is ASCII letters, digits, `-` and `_`, and starts with a letter or a \
digit. Names that start with `@` are reserved for sets fastgate defines, such as `@default`.",
    next: Some("fastgate help config-files"),
};

pub const EMPTY_INCLUDE: Code = Code {
    id: "FG2021",
    exit: ExitClass::Usage,
    title: "an include glob matches no file",
    explain: "A glob in `general.include` matched no file, so it adds nothing. This is a warning: an \
empty folder of parts can be on purpose. Remove the glob if it is a leftover.",
    next: Some("fastgate help config-files"),
};

pub const UNKNOWN_VARIABLE: Code = Code {
    id: "FG2023",
    exit: ExitClass::Usage,
    title: "a FASTGATE_ variable fastgate does not read",
    explain: "A variable whose name starts with `FASTGATE_` is set, but no command reads it, so it \
changes nothing. It is most likely a misspelling, such as `FASTGATE_TEIR` for `FASTGATE_TIER`. \
`fastgate config explain <key>` names the variable of each option. This is a warning.",
    next: Some("fastgate help config-files"),
};

pub const SKIPPED_LINK: Code = Code {
    id: "FG2025",
    exit: ExitClass::Usage,
    title: "an include glob did not enter a linked folder",
    explain: "An include glob walks real folders only. A symbolic link to a folder is never entered, \
so a link loop cannot trap the walk and no link leads outside the project, and the files under it \
are not included. Name the real folder in the glob, or replace the link with the folder. This is a \
warning.",
    next: Some("fastgate help config-files"),
};

pub const TRACKED_LOCAL: Code = Code {
    id: "FG2026",
    exit: ExitClass::Usage,
    title: "Git tracks or does not ignore a checkout-local config file",
    explain: "fastgate.local.toml and the files in .fastgate/local/ hold one person's settings for one \
checkout. Git should ignore them. Remove a tracked one from the index and keep the file in the \
checkout, and name the folder in .fastgate/.gitignore with the line `local/`.",
    next: Some("fastgate help config-files"),
};

pub const BAD_CONFIG_DIR: Code = Code {
    id: "FG2027",
    exit: ExitClass::Usage,
    title: "the machine settings directory is invalid",
    explain: "An explicit config-dir must name a directory containing a readable fastgate.toml. A relative path starts from the project root, and ~/ starts from the user's home.",
    next: Some("fastgate help config-files"),
};

pub const FILE_CONFIG_DIR: Code = Code {
    id: "FG2028",
    exit: ExitClass::Usage,
    title: "a project file chooses the machine settings folder",
    explain: "A project file may choose the machine settings folder. The message gives the file and line and the folder in use so you can check it before running a command.",
    next: Some("fastgate help config-files"),
};

pub const MOVED_RESERVE: Code = Code {
    id: "FG2029",
    exit: ExitClass::Usage,
    title: "the moved machine settings contain a reserve",
    explain: "The reserve that protects the machine comes from the fastgate home's fastgate.toml. A reserve in another settings directory has no effect.",
    next: Some("fastgate help config-files"),
};

pub const MULTIPLE_FILE_ROLES: Code = Code {
    id: "FG2031",
    exit: ExitClass::Usage,
    title: "one config file was used in more than one layer",
    explain: "A config file has one role, even when links give it several names. Keep the machine settings, project file, local override, extra JSON and included parts in distinct files.",
    next: Some("fastgate help config-files"),
};

pub const UNKNOWN_OPTION: Code = Code {
    id: "FG2030",
    exit: ExitClass::Usage,
    title: "no config key has this name",
    explain: "`fastgate config explain <key>` takes a dotted key such as `general.tier`, \
`rule.paths` or `target.<name>.reaches`. A name in angle brackets stands for any target or group name.",
    next: Some("fastgate config show"),
};

pub const ALL: &[&Code] = &[
    &NOT_FOUND,
    &UNREADABLE,
    &TOML_SYNTAX,
    &JSON_SYNTAX,
    &UNKNOWN_KEY,
    &WRONG_TYPE,
    &MISSING_KEY,
    &BAD_VALUE,
    &BAD_DURATION,
    &RULE_ACTION,
    &GROUP_EDGES,
    &BAD_INCLUDE,
    &NOT_IN_INCLUDE,
    &SET_TWICE,
    &BAD_NAME,
    &EMPTY_INCLUDE,
    &UNKNOWN_VARIABLE,
    &SKIPPED_LINK,
    &TRACKED_LOCAL,
    &BAD_CONFIG_DIR,
    &FILE_CONFIG_DIR,
    &MOVED_RESERVE,
    &UNKNOWN_OPTION,
    &MULTIPLE_FILE_ROLES,
    &KEY_WITHOUT_EFFECT,
    &DEPRECATED_KEY,
    &DUPLICATE_KEY,
    &MIN_VERSION,
    &FORBIDDEN_SETTING,
    &BAD_SET,
    &UNKNOWN_PROFILE_CRATE,
    &RUNNER_NOT_BUILT,
    &SKIP_NOT_EXACT,
    &SKIP_OVER,
    &UNUSED_RESOURCE,
    &RESOURCE_INPUT,
    &PROJECT_REQUIRED,
    &OUTSIDE_BOUNDARIES,
    &OTHER_BOUNDARY,
    &UNOWNED_CODE,
    &BOUNDARY_BAD,
    &BOUNDARY_READ,
    &TRACKED_IGNORED,
    &FORCE_INCLUDE,
    &UNWATCHED_FOLDER,
    &NO_RUNTIME_WATCH,
    &BOUNDARY_FILE,
    &IGNORE_LINE,
    &HIDDEN_CONFIG,
    &READS_UNWATCHED,
    &READS_PARTIAL,
    &OLD_LAYOUT,
    &LOCAL_CHANGES_GATE,
    &OLD_CONFIG,
    &COMPILED_READ,
    &CTEST_READS,
    &PROGRAMS_RUN,
];

pub const KEY_WITHOUT_EFFECT: Code = Code {
    id: "FG2032",
    exit: ExitClass::Usage,
    title: "this config key does nothing any more",
    explain: "The keys `git-ignore` and `cache.default-excludes` once said which ignored files a pass counts. fastgate decides that itself now, for every target alike. To count a file that Git ignores, name it in the target's `reads`, in a boundary's `include` or with a `!` line in `.fastignore`. To leave one out, add it to `.fastignore`. Then take the key out.",
    next: Some("fastgate config show"),
};

pub const DEPRECATED_KEY: Code = Code {
    id: "FG2033",
    exit: ExitClass::Failed,
    title: "this config key is an old one",
    explain: "An old key name still loads during the transition window, with a warning that names what took its place. A table that nothing took the place of, `[share]`, is read no more. Migrating the config puts the new names in and takes the rest out.",
    next: Some("fastgate config migrate"),
};

pub const DUPLICATE_KEY: Code = Code {
    id: "FG2034",
    exit: ExitClass::Usage,
    title: "a config key is set under both its old and new names in one file",
    explain: "Setting the same setting under its old and new names, or under both [test] and [testing], in one project or local file is ambiguous. In the global file both names may stand together only when their values are equal.",
    next: Some("fastgate config show"),
};

pub const MIN_VERSION: Code = Code {
    id: "FG2035",
    exit: ExitClass::Usage,
    title: "this project requires a newer version of fastgate",
    explain: "The project's [general] min-version is newer than the running fastgate binary. Upgrade fastgate before running commands in this repository. The other direction, a config older than this fastgate reads, is FG2060.",
    next: Some("fastgate --version"),
};

pub const OLD_CONFIG: Code = Code {
    id: "FG2060",
    exit: ExitClass::Usage,
    title: "this config was written for a fastgate older than the oldest this one reads",
    explain: "[general] min-version names the release a config was written for. Each release reads the \
configs written for itself and for releases back to the oldest it still reads unchanged, which `fastgate \
check` shows, because an older config can hold a layout or keys it no longer reads. `fastgate config \
migrate` converts the config in place, keeps its comments and raises min-version; `--dry-run` shows the \
change first. Commit what it writes. A config with no min-version is read key by key, as before.",
    next: Some("fastgate config migrate --dry-run"),
};

pub const FORBIDDEN_SETTING: Code = Code {
    id: "FG2037",
    exit: ExitClass::Usage,
    title: "this setting is never overridden by fastgate",
    explain: "fastgate refuses settings that can turn a failing check into a passing one or change which code is compiled, such as `debug-assertions`, `overflow-checks`, `panic`, `lto`, features or `cfg` for Rust, `strict` or `skip-lib-check` for TypeScript, `select` or `ignore` for Python, and `race` or `tags` for Go. They belong to the project's own files or to a target's `env`. The message says where each one goes.",
    next: Some("fastgate config show"),
};

pub const BAD_SET: Code = Code {
    id: "FG2038",
    exit: ExitClass::Usage,
    title: "invalid --set override or disallowed key",
    explain: "`--set <key>=<value>` sets a flag-settable option by its canonical name, or `budget`, `parallel` or `timeout` on an existing target. Only `reserve.cpu`, `reserve.memory` and `reserve.memory-floor` can override machine settings for one command. A project file cannot set the reserve. Legacy names, scope keys and new targets, rules or groups are refused.",
    next: Some("fastgate config show"),
};

pub const UNKNOWN_PROFILE_CRATE: Code = Code {
    id: "FG2039",
    exit: ExitClass::Usage,
    title: "a profile package override names no crate in this project",
    explain: "A `[rust.test.profile.package.<name>]` entry in the project file, includes, extra JSON, local file or `--set` must match a crate in the Cargo workspace or its dependency graph. Check the crate spelling or remove the entry.",
    next: Some("fastgate config show"),
};

pub const RUNNER_NOT_BUILT: Code = Code {
    id: "FG2040",
    exit: ExitClass::Usage,
    title: "this version cannot run the target's runner yet",
    explain: "The target names a runner that fastgate knows but does not run yet in this version. No command loads a config with such a target, because a target that starts no test must never look green. Until a newer version runs it, use `runner = \"command\"` with the tool's own command, and `junit = true` when it writes a JUnit report.",
    next: Some("fastgate --version"),
};

pub const SKIP_NOT_EXACT: Code = Code {
    id: "FG2041",
    exit: ExitClass::Usage,
    title: "the target's runner cannot leave out exactly one case",
    explain: "A `[[skip]]` entry leaves out the one case it names and no other. The Rust, pytest and CMake runners can do that, and so can a command with `per-file`. The other tools choose cases by a pattern that may match another case too, or start the whole suite, so fastgate refuses the entry. Skip the case in the test's own code, or move it to a target with `selection = \"opt-in\"`.",
    next: Some("fastgate help config-files"),
};

pub const RESOURCE_INPUT: Code = Code {
    id: "FG2062",
    exit: ExitClass::Usage,
    title: "a resource command needs clearer file inputs",
    explain: "List files the command reads in inputs. Keep helper scripts under .fastgate/resources/scripts/ so every resource counts them.",
    next: Some("fastgate check"),
};

pub const UNUSED_RESOURCE: Code = Code {
    id: "FG2061",
    exit: ExitClass::Usage,
    title: "no test target uses this resource",
    explain: "A resource definition has no consumer after boundary defaults and target overrides. This is a warning. Name the resource on a test target or its boundary when ready.",
    next: Some("fastgate check"),
};

pub const SKIP_OVER: Code = Code {
    id: "FG2042",
    exit: ExitClass::Usage,
    title: "a skipped case runs again, because its entry is over",
    explain: "The day in the entry's `until` has come. Days begin at 00:00 UTC. The case runs in every run again. Remove the entry, or give it a later day and say why.",
    next: Some("fastgate help config-files"),
};

pub const PROJECT_REQUIRED: Code = Code {
    id: "FG2043",
    exit: ExitClass::Usage,
    title: "this command requires a project fastgate.toml",
    explain: "This command works on a project, and no fastgate.toml was found in the starting folder or any folder above it, or the path found is not a file. Run `fastgate init` in the project root to create fastgate.toml. If it already exists, use `--dir` to start in its project. Machine commands work without a project.",
    next: Some("fastgate init --help"),
};

pub const OUTSIDE_BOUNDARIES: Code = Code {
    id: "FG2044",
    exit: ExitClass::Usage,
    title: "the starting folder is outside every boundary",
    explain: "A warning. The run started in a folder of the project that no boundary's paths hold, so the starting folder does not say which boundary is meant. Start at the project root or inside one of the boundary paths. If the current folder belongs to a boundary, add it to that boundary's paths. Set warnings.outside-boundaries to false to silence this warning.",
    next: Some("fastgate config show"),
};

pub const OTHER_BOUNDARY: Code = Code {
    id: "FG2045",
    exit: ExitClass::Usage,
    title: "the run selected only other boundaries",
    explain: "A warning. The run started inside one boundary, but every target it selected belongs to other boundaries, so no target of the boundary you are in runs. Check the selected names, or start at the project root to run across boundaries. Set warnings.other-boundary to false to silence this warning.",
    next: Some("fastgate plan"),
};

pub const UNOWNED_CODE: Code = Code {
    id: "FG2046",
    exit: ExitClass::Usage,
    title: "tracked code lies outside every boundary",
    explain: "A warning. Git tracks a source file that no boundary's paths hold, so no boundary owns it. Add the missing path to the boundary that owns this code. Set warnings.unowned-code to false if this project intentionally leaves code outside its boundaries.",
    next: Some("fastgate config show"),
};

pub const BOUNDARY_BAD: Code = Code {
    id: "FG2047",
    exit: ExitClass::Usage,
    title: "the project boundaries are invalid",
    explain: "The boundaries in the config do not fit together, and the message says where: a test target names no boundary or one that is not declared, a boundary has no paths or shares a name with a target or group, or a `uses` entry names an undeclared boundary, repeats one or closes a cycle. Give each test target exactly one boundary. A path can belong to more than one boundary. Each dependency must name a declared boundary and the dependencies must form no cycle.",
    next: Some("fastgate help config-files"),
};

pub const BOUNDARY_READ: Code = Code {
    id: "FG2048",
    exit: ExitClass::Usage,
    title: "a test opened an ignored file that no input names",
    explain: "A test opened a file that Git ignores, that was there and unchanged when the target started, and that no input, include, rewrites line or build tool names. Its content is now part of the pass, so an edit to it starts the target again. If tests read it, name it in the boundary's include; if it is a cache, name its folder in .fastignore. Files Git lists are never watched. Set warnings.ignored-read to false to silence this warning.",
    next: Some("fastgate config show"),
};

pub const COMPILED_READ: Code = Code {
    id: "FG2063",
    exit: ExitClass::Usage,
    title: "a build reads a file that no boundary counts for its target",
    explain: "A warning. The compiler or a build script read a file, such as one that `include_str!` names, that the target's boundary and its reads leave out: a document while docs are excluded, a file in no boundary, or one of a boundary the target does not use. The pass checks it by content, and fastgate remembers it for this project, so an edit to it selects the target with --changed and --delta. A machine that never built the target, such as a new CI runner, remembers nothing, so there the edit selects no test. Add the file to the target's reads.",
    next: Some("fastgate check"),
};

pub const CTEST_READS: Code = Code {
    id: "FG2064",
    exit: ExitClass::Usage,
    title: "a command target runs CTest, and its pass counts no header that the config leaves out",
    explain: "A warning. A target with `runner = \"command\"`, or one of its steps, calls ctest. fastgate does not know what the compiler read for such a target, so its pass counts only the files that its boundary and its reads name. An edit to a header elsewhere leaves the pass as it is, and a test that this edit breaks still answers green. `runner = \"cmake\"` builds and runs the same tests and counts every header that the compiler read. A target that sets cache-inputs to never keeps no pass and gets no warning.",
    next: Some("fastgate help config-files"),
};

pub const PROGRAMS_RUN: Code = Code {
    id: "FG2065",
    exit: ExitClass::Usage,
    title: "ignored files keep the tests of a CMake target from keeping passes of their own",
    explain: "A warning. A `[cmake]` entry in `.fastgate/reads.toml` lets a test keep its own pass, so an edit starts only the tests whose programs changed. While the tests run, fastgate watches the files in the target's reach that Git ignores and nothing names. One of them was opened or is new, or not all could be watched. Nobody can tell whether a test read it and which, so no test that ran keeps a pass of its own, and each runs again after the next edit. The target's own pass is not touched. If another program did it, such as an editor that indexes the checkout or a build of your own, the next run can keep them. Add a folder or a file that no test reads to `.fastignore`. Name one that a test reads in the test's `[cmake]` entry and in the target's reads.",
    next: Some("fastgate config show"),
};

pub const TRACKED_IGNORED: Code = Code {
    id: "FG2049",
    exit: ExitClass::Usage,
    title: "Git tracks files that fastgate ignores by default",
    explain: "A warning. Git tracks files whose names fastgate leaves out of every boundary by default, such as docs, logs and build output folders, so they count for no target unless an include names them. Check whether these files belong in Git. If a test depends on one, name it in include or reads. Set warnings.tracked-ignored to false to silence this warning.",
    next: Some("fastgate config show"),
};

pub const FORCE_INCLUDE: Code = Code {
    id: "FG2050",
    exit: ExitClass::Usage,
    title: "a boundary includes files that fastgate ignores by default",
    explain: "A warning. A boundary's include names files that fastgate leaves out by default, such as docs, logs or build output. These files count because include names them, so an edit to one starts the boundary's targets again. Check that each file is an input. Set warnings.force-include to false to silence this warning.",
    next: Some("fastgate config show"),
};

pub const UNWATCHED_FOLDER: Code = Code {
    id: "FG2051",
    exit: ExitClass::Usage,
    title: "some ignored files could not be watched",
    explain: "On Linux, fastgate watches the ignored files that a boundary's key leaves out while its test runs. A folder could not be watched, more folders were found than one watch takes, or events were lost, so a read there can go unseen. The pass is still stored. If tests read such files, name them in reads. Set warnings.unwatched-folder to false to silence this warning.",
    next: Some("fastgate config show"),
};

pub const NO_RUNTIME_WATCH: Code = Code {
    id: "FG2052",
    exit: ExitClass::Usage,
    title: "this platform cannot watch reads outside a boundary",
    explain: "A warning. Only Linux watches the ignored files a test opens that its boundary's key leaves out. On this platform a pass relies on the committed boundaries, include and reads, so a file the tests read that none of them names can change without starting the target again. Name such files in include or reads. Set warnings.runtime-watch to false to hide this warning.",
    next: Some("fastgate config show"),
};

pub const BOUNDARY_FILE: Code = Code {
    id: "FG2053",
    exit: ExitClass::Usage,
    title: "a boundary's file does not fit",
    explain: "Each boundary has one TOML file, `.fastgate/boundaries/<name>.toml`, and the file's name is \
the boundary's name. It holds the boundary's keys, such as `paths`, `uses`, `ignore`, `env` and `wrap`, \
and one `[target.<name>]` for each target that tests it. fastgate does not start when a boundary is also \
defined in fastgate.toml; when two files define one target; when a target in the file says `boundary`, \
which the file's name already says; when the file holds a setting of the whole project, such as \
`[cache]`; or when the folder holds anything else. Fix: keep each boundary and each target in one file, \
and set the project's own settings in fastgate.toml.",
    next: Some("fastgate help config-files"),
};

pub const HIDDEN_CONFIG: Code = Code {
    id: "FG2059",
    exit: ExitClass::Usage,
    title: "Git ignores a project configuration file",
    explain: "Remove the ignore rule or force-add and commit the named project file. An ignored untracked .fastignore never narrows coverage.",
    next: Some("fastgate help config-files"),
};

pub const IGNORE_LINE: Code = Code {
    id: "FG2054",
    exit: ExitClass::Usage,
    title: "a .fastignore file cannot be read",
    explain: "Use Git ignore syntax in the project root or a subfolder. A child cannot be restored while its parent is excluded. Move the old file out of .fastgate/ with fastgate config migrate.",
    next: Some("fastgate help config-files"),
};

pub const OLD_LAYOUT: Code = Code {
    id: "FG2057",
    exit: ExitClass::Usage,
    title: "the project's config has the layout of fastgate 0.3.2 and older",
    explain: "From 0.3.3, fastgate.toml holds only the settings of the whole project. Each boundary has a \
file of its own with the targets that test it, `.fastgate/boundaries/<name>.toml`, and the paths every \
boundary leaves out are in `.fastignore`. fastgate no longer reads `[boundary.<name>]`, \
`[target.<name>]` or `ignore` in fastgate.toml and its includes, the files \
`.fastgate/boundaries/<name>/settings`, or the folder `.fastgate/targets/`. `fastgate config migrate` \
converts the project in place and keeps the comments; `--dry-run` shows the change first. Commit what it \
writes.",
    next: Some("fastgate config migrate --dry-run"),
};

pub const READS_UNWATCHED: Code = Code {
    id: "FG2055",
    exit: ExitClass::CouldNotRun,
    title: "the files a target reads could not be watched",
    explain: "`fastgate check --reads` runs one target once under a watch of the whole checkout and lists the files it opened that its pass does not count. Here nothing was watched: only Linux can watch file opens, the watch could not start, the target did not start, or its pass key could not be made. An empty list would read as a target that reads nothing, so none is given.",
    next: Some("fastgate check"),
};

pub const READS_PARTIAL: Code = Code {
    id: "FG2056",
    exit: ExitClass::CouldNotRun,
    title: "the read audit is incomplete",
    explain: "`fastgate check --reads` could not watch every folder or verify every input key. A watch gap can hide reads. Files opened without a verified key appear separately because they may already count.",
    next: Some("fastgate check"),
};

pub const LOCAL_CHANGES_GATE: Code = Code {
    id: "FG2058",
    exit: ExitClass::Usage,
    title: "a local file changes what a commit's gate runs",
    explain: "A warning. `fastgate gate --exact`, and so `fastgate merge`, checks that a checkout is exactly one commit and that the commit holds the gate's own config. `fastgate.local.toml` and the files in `.fastgate/local/` are this machine's own settings and are not in the commit, but one of them defines or changes the targets, boundaries or gate settings named here, so a fresh checkout of the commit would gate it differently. The gate still runs and its pass counts. Move the change into the committed config, or leave it out of the local file before you merge.",
    next: Some("fastgate config show"),
};
