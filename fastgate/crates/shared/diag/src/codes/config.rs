//! Codes for the config area: `FG2000` to `FG2999`. Add each new code to `ALL`.
//!
//! Every config error exits 2, because the fix is an edit to a file, a variable or a flag.

use crate::{Code, ExitClass};

pub const NOT_FOUND: Code = Code {
    id: "FG2001",
    exit: ExitClass::Usage,
    title: "no .fastgate/fastgate.yaml was found",
    explain: "fastgate looks for `.fastgate/fastgate.yaml` in the current folder and each folder \
above it, or reads the file `--config <path>` or `FASTGATE_CONFIG` names. The folder that holds \
`.fastgate/` is the project's main folder, where every path in the config starts. `fastgate init` \
writes the config from the project's manifests, and `fastgate init --print` shows it first. No \
command runs on a guessed config.\n\nWhen the project is in another folder, name it: `fastgate \
--dir <folder>` runs there, and `fastgate --worktree <name>` runs in the worktree with that branch \
or folder name.",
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
    explain: "Only a config in the old form, `fastgate.toml`, can cause this. The file does not \
parse as TOML 1.1. The location points at the first place the parser could not read. Nothing in \
the file is used until it parses.",
    next: Some("fastgate check"),
};

pub const JSON_SYNTAX: Code = Code {
    id: "FG2004",
    exit: ExitClass::Usage,
    title: "fastgate.extra.json is not valid JSON",
    explain: "Only a config in the old form can cause this, because the new one has no JSON file. \
The extra JSON file must be plain JSON: no comments, no trailing commas and no repeated keys. The \
location points at the first place the parser could not read.",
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
    explain: "The entry needs this key and has no default for it, such as `run` in a `custom` \
command or `reason` in `.fastgate/skip.yaml`. The location points at the entry.",
    next: Some("fastgate help config-files"),
};

pub const BAD_VALUE: Code = Code {
    id: "FG2013",
    exit: ExitClass::Usage,
    title: "a config value is not allowed",
    explain: "The value has the right type but is not one the key accepts, such as an unknown \
`language` or an empty list where at least one entry is needed. A file that is not valid YAML \
gives this code too, at the first place that could not be read. The message lists the allowed \
values when there is a fixed set.",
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
    explain: "Only a config in the old form, `fastgate.toml`, can cause this. A `[[rule]]` says \
what a matching path does: `owner = \"<name>\"` gives it to a target or a group, `ignore = true` \
says no check reads it. A rule with both, or with neither, does not say which.",
    next: Some("fastgate help config-files"),
};

pub const GROUP_EDGES: Code = Code {
    id: "FG2016",
    exit: ExitClass::Usage,
    title: "a group needs exactly one of `reaches` and `selects`",
    explain: "Only a config in the old form, `fastgate.toml`, can cause this. A group either \
reaches names, which selection follows until nothing new is added, or selects targets directly, \
which it does not follow further. A group with both, or with neither, does not say which.",
    next: Some("fastgate help config-files"),
};

pub const BAD_INCLUDE: Code = Code {
    id: "FG2017",
    exit: ExitClass::Usage,
    title: "an include is not valid",
    explain: "Only a config in the old form, `fastgate.toml`, can cause this. `general.include` \
lists paths and globs such as `fastgate.d/*.toml`. Relative globs stay in the project. An explicit \
absolute or home-prefixed folder can hold external parts, and a link may not leave the include's \
root. A literal path must name a file. Parts merge in path order.",
    next: Some("fastgate help config-files"),
};

pub const NOT_IN_INCLUDE: Code = Code {
    id: "FG2018",
    exit: ExitClass::Usage,
    title: "this key is not allowed in this config file",
    explain: "Each config key belongs to specific files. `min-version`, `id`, `checks`, `gate`, \
`merge` and `quiet` stand in `.fastgate/fastgate.yaml`, what holds for one language in \
`.fastgate/languages/<language>.yaml`, a boundary with its tests and its own commands in \
`.fastgate/boundaries/<name>.yaml`, and the paths that no check reads in `.fastignore`. The \
settings of this computer, such as `reserve`, `ram`, `retention` and `log`, stand in \
`~/.fastgate/fastgate.yaml`, which takes no setting that can change a result.",
    next: Some("fastgate help config-files"),
};

pub const SET_TWICE: Code = Code {
    id: "FG2019",
    exit: ExitClass::Usage,
    title: "a key is set in two project files",
    explain: "Only a config in the old form, `fastgate.toml`, can cause this. The project file and \
its includes are one config split into parts, so each key is set in one of them only; which one \
should win is not written down. `[[rule]]` lists are the exception: they join, the project file's \
rules first. To override a value on purpose, use `fastgate.extra.json`, the checkout-local \
`fastgate.local.toml`, a `FASTGATE_*` variable or a flag.",
    next: Some("fastgate help config-files"),
};

pub const BAD_NAME: Code = Code {
    id: "FG2020",
    exit: ExitClass::Usage,
    title: "a name in the config is not valid",
    explain: "The name of a boundary, a group of tests, a `custom` command, a recipe or a service \
is ASCII letters, digits, `-` and `_`, and starts with a letter or a digit. Names that start with \
`@` are reserved for sets fastgate defines, such as `@default`.",
    next: Some("fastgate help config-files"),
};

pub const EMPTY_INCLUDE: Code = Code {
    id: "FG2021",
    exit: ExitClass::Usage,
    title: "an include glob matches no file",
    explain: "Only a config in the old form, `fastgate.toml`, can cause this. A glob in \
`general.include` matched no file, so it adds nothing. This is a warning: an empty folder of parts \
can be on purpose. Remove the glob if it is a leftover.",
    next: Some("fastgate help config-files"),
};

pub const UNKNOWN_VARIABLE: Code = Code {
    id: "FG2023",
    exit: ExitClass::Usage,
    title: "a FASTGATE_ variable fastgate does not read",
    explain: "A variable whose name starts with `FASTGATE_` is set, but no command reads it, so it \
changes nothing. It is most likely a misspelling, such as `FASTGATE_CASE_LIMITS` for \
`FASTGATE_CASE_LIMIT`. `fastgate config explain <key>` names the variable of each option. This is \
a warning.",
    next: Some("fastgate help config-files"),
};

pub const SKIPPED_LINK: Code = Code {
    id: "FG2025",
    exit: ExitClass::Usage,
    title: "an include glob did not enter a linked folder",
    explain: "Only a config in the old form, `fastgate.toml`, can cause this. An include glob \
walks real folders only. A symbolic link to a folder is never entered, so a link loop cannot trap \
the walk and no link leads outside the project, and the files under it are not included. Name the \
real folder in the glob, or replace the link with the folder. This is a warning.",
    next: Some("fastgate help config-files"),
};

pub const TRACKED_LOCAL: Code = Code {
    id: "FG2026",
    exit: ExitClass::Usage,
    title: "Git tracks or does not ignore a checkout-local config file",
    explain: "The files in `.fastgate/local/` hold one person's settings for one checkout. Git \
should ignore them. Remove a tracked one from the index and keep the file in the checkout, and \
name the folder in `.fastgate/.gitignore` with the line `local/`.",
    next: Some("fastgate help config-files"),
};

pub const BAD_CONFIG_DIR: Code = Code {
    id: "FG2027",
    exit: ExitClass::Usage,
    title: "the machine settings directory is invalid",
    explain: "`--config-dir` or `FASTGATE_CONFIG_DIR` must name a folder that holds a readable `fastgate.yaml` with the settings of this computer. A relative path starts from the project's main folder, and `~/` from the user's home.",
    next: Some("fastgate help config-files"),
};

pub const FILE_CONFIG_DIR: Code = Code {
    id: "FG2028",
    exit: ExitClass::Usage,
    title: "a project file chooses the machine settings folder",
    explain: "Only a config in the old form, `fastgate.toml`, can cause this, with its key `config-dir`. A project file may choose the machine settings folder. The message gives the file and line and the folder in use so you can check it before running a command.",
    next: Some("fastgate help config-files"),
};

pub const MOVED_RESERVE: Code = Code {
    id: "FG2029",
    exit: ExitClass::Usage,
    title: "the moved machine settings contain a reserve",
    explain: "The `reserve` that protects the machine comes from `fastgate.yaml` in fastgate's home, `~/.fastgate`. A `reserve` in another settings folder has no effect.",
    next: Some("fastgate help config-files"),
};

pub const MULTIPLE_FILE_ROLES: Code = Code {
    id: "FG2031",
    exit: ExitClass::Usage,
    title: "one config file was used in more than one layer",
    explain: "A config file has one role, even when links give it several names. Keep the settings of this computer, the project's files and those in `.fastgate/local/` apart.",
    next: Some("fastgate help config-files"),
};

pub const UNKNOWN_OPTION: Code = Code {
    id: "FG2030",
    exit: ExitClass::Usage,
    title: "no config key has this name",
    explain: "`fastgate config explain <key>` takes a dotted key such as `checks.case-limit`, \
`merge.into` or `<boundary>.<test>.limit`. A name in angle brackets stands for any boundary or \
group of tests.",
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
    &OLD_FILES,
    &NOT_MIGRATED,
    &UNRUN_TESTS,
    &COMPILED_READ,
    &IMPORT_OUTSIDE,
    &CTEST_READS,
    &PROGRAMS_RUN,
];

pub const KEY_WITHOUT_EFFECT: Code = Code {
    id: "FG2032",
    exit: ExitClass::Usage,
    title: "this config key does nothing any more",
    explain: "Only a config in the old form, `fastgate.toml`, can cause this. The keys `git-ignore` and `cache.default-excludes` once said which ignored files a pass counts. fastgate decides that itself now, for every check alike. To count a file that Git ignores, name it in the `reads` of the test or its boundary, or with a `!` line in `.fastignore`. To leave one out, add it to `.fastignore`. Then take the key out.",
    next: Some("fastgate config show"),
};

pub const DEPRECATED_KEY: Code = Code {
    id: "FG2033",
    exit: ExitClass::Failed,
    title: "this config key is an old one",
    explain: "Only a config in the old form, `fastgate.toml`, can cause this. An old key name still loads during the transition window, with a warning that names what took its place. A table that nothing took the place of, `[share]`, is read no more. Migrating the config puts the new names in and takes the rest out.",
    next: Some("fastgate config migrate"),
};

pub const DUPLICATE_KEY: Code = Code {
    id: "FG2034",
    exit: ExitClass::Usage,
    title: "a config key is set under both its old and new names in one file",
    explain: "Only a config in the old form, `fastgate.toml`, can cause this. Setting the same setting under its old and new names, or under both [test] and [testing], in one project or local file is ambiguous. In the global file both names may stand together only when their values are equal.",
    next: Some("fastgate config show"),
};

pub const MIN_VERSION: Code = Code {
    id: "FG2035",
    exit: ExitClass::Usage,
    title: "this project requires a newer version of fastgate",
    explain: "`min-version` in `.fastgate/fastgate.yaml` is newer than the fastgate that runs. Upgrade fastgate before running commands in this repository. The other direction, a config older than this fastgate reads, is FG2060.",
    next: Some("fastgate --version"),
};

pub const OLD_CONFIG: Code = Code {
    id: "FG2060",
    exit: ExitClass::Usage,
    title: "this config was written for a fastgate older than the oldest this one reads",
    explain: "`min-version` names the release a config was written for. Each release reads the \
configs written for itself and for releases back to the oldest it still reads unchanged, which \
`fastgate check` shows, because an older config can hold a layout or keys it no longer reads. \
A config in the old form, `fastgate.toml`, gives this code whatever its `min-version` says. \
`fastgate config migrate` shows it in the new form and writes nothing; `--write` writes the new \
files beside the old ones.",
    next: Some("fastgate config migrate"),
};

pub const FORBIDDEN_SETTING: Code = Code {
    id: "FG2037",
    exit: ExitClass::Usage,
    title: "this setting is never overridden by fastgate",
    explain: "fastgate refuses settings that can turn a failing check into a passing one or change which code is compiled, such as `debug-assertions`, `overflow-checks`, `panic`, `lto`, features or `cfg` for Rust, `strict` or `skip-lib-check` for TypeScript, `select` or `ignore` for Python, and `race` or `tags` for Go. They belong to the project's own files, such as `Cargo.toml`, or to the `env` of a boundary or a group of tests. The message says where each one goes.",
    next: Some("fastgate config show"),
};

pub const BAD_SET: Code = Code {
    id: "FG2038",
    exit: ExitClass::Usage,
    title: "invalid --set override or disallowed key",
    explain: "`--set <key>=<value>` sets one option for one command by the name it has in the config, such as `checks.fail-fast`, or `case-limit`, `parallel` or `limit` of a group of tests that exists, such as `api.unit.limit`. Of the settings of this computer it takes only `reserve.cpu`, `reserve.memory` and `reserve.memory-floor`. A project's files cannot set the reserve. Names of the old form and new boundaries, tests or commands are refused.",
    next: Some("fastgate config show"),
};

pub const UNKNOWN_PROFILE_CRATE: Code = Code {
    id: "FG2039",
    exit: ExitClass::Usage,
    title: "a profile package override names no crate in this project",
    explain: "A name under `profile.package` in `.fastgate/languages/rust.yaml`, in the same file in `.fastgate/local/`, or in `--set` must match a crate in the Cargo workspace or its dependency graph. Check the crate spelling or remove the entry.",
    next: Some("fastgate config show"),
};

pub const RUNNER_NOT_BUILT: Code = Code {
    id: "FG2040",
    exit: ExitClass::Usage,
    title: "this version cannot run the tests with this tool yet",
    explain: "The config names a test tool that fastgate knows but does not run yet in this version. No command loads such a config, because a group of tests that starts no test must never look green. Until a newer version runs it, write the tool's own command under `custom` in the boundary's file, with `type: test`, and `report: junit` when it writes a JUnit report.",
    next: Some("fastgate --version"),
};

pub const SKIP_NOT_EXACT: Code = Code {
    id: "FG2041",
    exit: ExitClass::Usage,
    title: "the test tool cannot leave out exactly one case",
    explain: "An entry in `.fastgate/skip.yaml` leaves out the one case it names and no other. The tests of Rust, pytest and CMake can do that, and so can a `custom` command with `each`. The other tools choose cases by a pattern that may match another case too, or start the whole suite, so fastgate refuses the entry. Skip the case in the test's own code, or move it to a group of tests with `when: asked`.",
    next: Some("fastgate help config-files"),
};

pub const RESOURCE_INPUT: Code = Code {
    id: "FG2062",
    exit: ExitClass::Usage,
    title: "a resource command needs clearer file inputs",
    explain: "A command of a service or recipe in `.fastgate/` reads a file that nothing names. List it in `reads`. A script that stands in the command counts by itself, and what the script opens belongs in `reads` too. `reads: []` says that it opens no other file.",
    next: Some("fastgate check"),
};

pub const UNUSED_RESOURCE: Code = Code {
    id: "FG2061",
    exit: ExitClass::Usage,
    title: "no test uses this resource",
    explain: "A service in `.fastgate/resources/` is named by no boundary, no group of tests and no `custom` command. This is a warning. Name it in `resources` of the test that needs it, or of its boundary.",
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
    title: "this command requires a project with .fastgate/fastgate.yaml",
    explain: "This command works on a project, and no `.fastgate/fastgate.yaml` was found in the starting folder or any folder above it, or the path found is not a file. Run `fastgate init` in the project's main folder to create it. If it already exists, use `--dir` to start in its project. Machine commands work without a project.",
    next: Some("fastgate init --help"),
};

pub const OUTSIDE_BOUNDARIES: Code = Code {
    id: "FG2044",
    exit: ExitClass::Usage,
    title: "the starting folder is outside every boundary",
    explain: "A warning. The run started in a folder of the project that no boundary's paths hold, so the starting folder does not say which boundary is meant. Start at the project root or inside one of the boundary paths. If the current folder belongs to a boundary, add it to that boundary's paths. Add `outside-boundaries` to `quiet` in `.fastgate/fastgate.yaml` to silence this warning.",
    next: Some("fastgate config show"),
};

pub const OTHER_BOUNDARY: Code = Code {
    id: "FG2045",
    exit: ExitClass::Usage,
    title: "the run selected only other boundaries",
    explain: "A warning. The run started inside one boundary, but every target it selected belongs to other boundaries, so no target of the boundary you are in runs. Check the selected names, or start at the project root to run across boundaries. Add `other-boundary` to `quiet` in `.fastgate/fastgate.yaml` to silence this warning.",
    next: Some("fastgate plan"),
};

pub const UNOWNED_CODE: Code = Code {
    id: "FG2046",
    exit: ExitClass::Usage,
    title: "code lies outside every boundary",
    explain: "A warning. No boundary's paths hold a source file that Git tracks or that is new, so no boundary owns it. A new file that Git ignores does not count. Add the missing path to `paths` of the boundary that owns this code. Add `unowned-code` to `quiet` in `.fastgate/fastgate.yaml` if this project leaves code outside its boundaries on purpose. With `strict: [unowned-code]` it is an error: `fastgate gate` is red when a change has a file that no boundary has. A document needs none, nor does a file that only tells Git or an editor something, such as `.editorconfig`, or one that every test counts, such as `.gitignore` or a lock file at the top. Put any other file in a boundary or in `.fastignore`.",
    next: Some("fastgate config show"),
};

pub const BOUNDARY_BAD: Code = Code {
    id: "FG2047",
    exit: ExitClass::Usage,
    title: "the project boundaries are invalid",
    explain: "The boundaries in `.fastgate/boundaries/` do not fit together, and the message says where: a boundary has no `paths`, two names differ only in case, or a `uses` entry names a boundary that has no file, repeats one or closes a circle. A path can belong to more than one boundary. Each name in `uses` must be a boundary with a file of its own, and the names must form no circle.",
    next: Some("fastgate help config-files"),
};

pub const BOUNDARY_READ: Code = Code {
    id: "FG2048",
    exit: ExitClass::Usage,
    title: "a test opened an ignored file that the config does not name",
    explain: "A test opened a file that Git ignores, that was there and unchanged when the target started, and that no `reads`, `writes`, line in `.fastignore` or build tool names. Its content is now part of the pass, so an edit to it starts the target again. If tests read it, name it in `reads` in the boundary's file; if it is a cache, name its folder in `.fastignore`. Files Git lists are never watched. Add `ignored-read` to `quiet` in `.fastgate/fastgate.yaml` to silence this warning.",
    next: Some("fastgate config show"),
};

pub const COMPILED_READ: Code = Code {
    id: "FG2063",
    exit: ExitClass::Usage,
    title: "a build reads a file that no boundary counts for its target",
    explain: "A warning. The compiler, a build script or a type check read a file, such as one that `include_str!` names or a module of another boundary, that the target's boundary and its `reads` leave out: a document, a file in no boundary, or one of a boundary that `uses` does not name. The pass checks it by content, and fastgate remembers it for this project, so an edit to it selects the target with --changed and --delta. A machine that never built the target, such as a new CI runner, remembers nothing, so there the edit selects no test. Add the file to `reads` in the boundary's file.",
    next: Some("fastgate check"),
};

pub const IMPORT_OUTSIDE: Code = Code {
    id: "FG2068",
    exit: ExitClass::Usage,
    title: "tests import a file that does not count for them",
    explain: "A warning of `fastgate check` for Python, TypeScript and JavaScript. A test file, or code that it loads, imports a file of a boundary that its own does not name in `uses`, or a file that no boundary has. An edit to that file starts none of these tests, and their old pass answers, although a fresh run could be red. Write the line that the message names. fastgate reads the imports from the text of the files, so it does not see a name that the code computes, or a data file that a test opens: name those in `reads`. The gate does not look for this, because it would have to read all code each time.",
    next: Some("fastgate check"),
};

pub const CTEST_READS: Code = Code {
    id: "FG2064",
    exit: ExitClass::Usage,
    title: "a command of the project runs CTest, and its pass counts no header that the config leaves out",
    explain: "A warning. A command under `custom`, or a recipe that it needs, calls ctest. fastgate does not know what the compiler read for such a command, so its pass counts only the files that its boundary and its `reads` name. An edit to a header elsewhere leaves the pass as it is, and a test that this edit breaks still answers green. A boundary with `language: c` builds and runs the same tests and counts every header that the compiler read. A command with `reuse: false` keeps no pass and gets no warning.",
    next: Some("fastgate help config-files"),
};

pub const PROGRAMS_RUN: Code = Code {
    id: "FG2065",
    exit: ExitClass::Usage,
    title: "ignored files keep the tests of CMake from keeping passes of their own",
    explain: "A warning. Only a config in the old form can cause this, with a `[cmake]` entry in `.fastgate/reads.toml`. The entry lets a test keep its own pass, so an edit starts only the tests whose programs changed. While the tests run, fastgate watches the files in the target's reach that Git ignores and nothing names. One of them was opened or is new, or not all could be watched. Nobody can tell whether a test read it and which, so no test that ran keeps a pass of its own, and each runs again after the next edit. The target's own pass is not touched. If another program did it, such as an editor that indexes the checkout or a build of your own, the next run can keep them. Add a folder or a file that no test reads to `.fastignore`. Name one that a test reads in the test's `[cmake]` entry and in the target's reads.",
    next: Some("fastgate config show"),
};

pub const TRACKED_IGNORED: Code = Code {
    id: "FG2049",
    exit: ExitClass::Usage,
    title: "Git tracks files that fastgate ignores by default",
    explain: "A warning. fastgate leaves documents out of every boundary, and also what lies below a folder `docs` and is no code, such as `docs/api.json`. So those files count for no check unless the config names them. The warning names such files that Git tracks, but no README, licence, changelog or Markdown file. If a test reads one, name it in the test's `reads`, or with a `!` line in `.fastignore`. Add `tracked-ignored` to `quiet` in `.fastgate/fastgate.yaml` to silence this warning.",
    next: Some("fastgate config show"),
};

pub const FORCE_INCLUDE: Code = Code {
    id: "FG2050",
    exit: ExitClass::Usage,
    title: "the config brings back files that fastgate ignores by default",
    explain: "A warning. A `!` line in `.fastignore` names files that fastgate leaves out by default, such as docs, logs or build output. These files count because of that line, so an edit to one starts the tests of its boundary again. Check that a test reads each file. Add `force-include` to `quiet` in `.fastgate/fastgate.yaml` to silence this warning.",
    next: Some("fastgate config show"),
};

pub const UNWATCHED_FOLDER: Code = Code {
    id: "FG2051",
    exit: ExitClass::Usage,
    title: "some ignored files could not be watched",
    explain: "On Linux, fastgate watches the ignored files that a boundary's key leaves out while its test runs. A folder could not be watched, more folders were found than one watch takes, or events were lost, so a read there can go unseen. The pass is still stored. If tests read such files, name them in `reads`. Add `unwatched-folder` to `quiet` in `.fastgate/fastgate.yaml` to silence this warning.",
    next: Some("fastgate config show"),
};

pub const NO_RUNTIME_WATCH: Code = Code {
    id: "FG2052",
    exit: ExitClass::Usage,
    title: "this platform cannot watch reads outside a boundary",
    explain: "A warning. Only Linux watches the ignored files a test opens that its boundary's key leaves out. On this platform a pass relies on the committed `paths`, `reads` and `.fastignore`, so a file the tests read that none of them names can change without starting the target again. Name such files in `reads`. Add `runtime-watch` to `quiet` in `.fastgate/fastgate.yaml` to hide this warning.",
    next: Some("fastgate config show"),
};

pub const BOUNDARY_FILE: Code = Code {
    id: "FG2053",
    exit: ExitClass::Usage,
    title: "a boundary's file does not fit",
    explain: "Each boundary has one file, `.fastgate/boundaries/<name>.yaml`, and the file's name \
is the boundary's name. It holds what belongs to this part of the code, such as `paths`, `uses`, \
`language`, `env`, `test` and `custom`. fastgate does not start when the file holds a setting of \
the whole project, such as `merge`, or when the folder holds anything else, such as a file with \
another ending. Fix: keep each boundary in one file, and set the project's own settings in \
`.fastgate/fastgate.yaml`.",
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
    explain: "Use Git ignore syntax in the project root or a subfolder. A child cannot be restored while its parent is excluded. The file stands in the project's main folder, not in `.fastgate/`.",
    next: Some("fastgate help config-files"),
};

pub const OLD_LAYOUT: Code = Code {
    id: "FG2057",
    exit: ExitClass::Usage,
    title: "the config has the form of fastgate 0.8 or older",
    explain: "The project still has a `fastgate.toml`, and no `.fastgate/fastgate.yaml` that \
takes its place. From 0.9.0, fastgate reads only the YAML files in `.fastgate/`, so nothing runs \
before the config is moved. Run `fastgate config migrate`: it shows the new files and writes \
nothing. Then run it with `--write`. The old files stay until `--remove-old`. As a warning, this \
code names a `fastgate.toml` in `~/.fastgate` that stands beside the new `fastgate.yaml`, so \
nothing reads it. fastgate 0.8.1 is the last version that reads the old form. A config \
from before 0.4.2 needs its `fastgate config migrate` first, then the one of this version.",
    next: Some("fastgate config migrate"),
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

pub const OLD_FILES: Code = Code {
    id: "FG2066",
    exit: ExitClass::Failed,
    title: "config files of fastgate 0.8 are still there",
    explain: "`fastgate config migrate --check` ends with exit 1 while a project still has files of the old form, `fastgate.toml` and the other `.toml` files in `.fastgate/`. Without the new files nothing else runs. Beside them the old ones do nothing, `fastgate check` names them in a warning, and `fastgate config migrate --remove-old` deletes them.",
    next: Some("fastgate config migrate"),
};

pub const NOT_MIGRATED: Code = Code {
    id: "FG2067",
    exit: ExitClass::Usage,
    title: "fastgate config migrate changed nothing",
    explain: "The new config files are not written, or the old ones are not deleted, for the reason that the message names. A file that a person made is never written over. An old file goes only when Git holds it as it is, so commit it first. The old files also stay while the new ones do not load. When the project has moved already and you changed the new files, go on with `fastgate config migrate --remove-old`.",
    next: Some("fastgate config migrate"),
};

pub const UNRUN_TESTS: Code = Code {
    id: "FG2069",
    exit: ExitClass::Usage,
    title: "no group runs a test file",
    explain: "A warning. A boundary has groups of tests of its own, and none of them takes a file that is a test by its name, so that test never runs and a red one is never seen. Add its folder to `files` of a group, or give it a group of its own. A group with `when: asked` runs only by its name or with `--all`. A file that is no test needs another name, or a `!` line in `paths`. fastgate knows this for pytest, Vitest, Jest and Bun, whose tests are files.",
    next: Some("fastgate config show"),
};

pub const LOCAL_CHANGES_GATE: Code = Code {
    id: "FG2058",
    exit: ExitClass::Usage,
    title: "a local file changes what a commit's gate runs",
    explain: "A warning. `fastgate gate --exact`, and so `fastgate merge`, checks that a checkout is exactly one commit and that the commit holds the gate's own config. The files in `.fastgate/local/` are this checkout's own settings and are not in the commit, but one of them defines or changes the boundaries, tests or gate settings named here, so a fresh checkout of the commit would gate it differently. The gate still runs and its pass counts. Move the change into the committed config, or leave it out of the local file before you merge.",
    next: Some("fastgate config show"),
};
