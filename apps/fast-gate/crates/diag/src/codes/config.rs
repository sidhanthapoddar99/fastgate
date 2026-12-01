//! Codes for the config area: `FG2000` to `FG2999`. Add each new code to `ALL`.
//!
//! Every config error exits 2, because the fix is an edit to a file, a variable or a flag.

use crate::{Code, ExitClass};

pub const NOT_FOUND: Code = Code {
    id: "FG2001",
    exit: ExitClass::Usage,
    title: "no fast-gate.toml was found",
    explain: "fast-gate looks for `fast-gate.toml` in the current folder and each folder above it, or reads \
the file `--config <path>` or `FASTGATE_CONFIG` names. The folder that holds it is the project root, the \
root of every path in it. Create one at the project root, or pass `--config`.",
    next: Some("fast-gate help config-files"),
};

pub const UNREADABLE: Code = Code {
    id: "FG2002",
    exit: ExitClass::Usage,
    title: "a config file could not be read",
    explain: "fast-gate found a config file but could not read it, or it is not UTF-8 text. The message \
names the file and the operating system's reason.",
    next: Some("fast-gate help config-files"),
};

pub const TOML_SYNTAX: Code = Code {
    id: "FG2003",
    exit: ExitClass::Usage,
    title: "a config file is not valid TOML",
    explain: "The file does not parse as TOML 1.1. The location points at the first place the parser \
could not read. Nothing in the file is used until it parses.",
    next: Some("fast-gate check"),
};

pub const JSON_SYNTAX: Code = Code {
    id: "FG2004",
    exit: ExitClass::Usage,
    title: "fast-gate.extra.json is not valid JSON",
    explain: "The extra JSON file must be plain JSON: no comments, no trailing commas and no repeated \
keys. The location points at the first place the parser could not read.",
    next: Some("fast-gate check"),
};

pub const UNKNOWN_KEY: Code = Code {
    id: "FG2010",
    exit: ExitClass::Usage,
    title: "a config key is unknown",
    explain: "Every key in a config file must be one fast-gate reads, because a misspelt key would \
otherwise be ignored and its setting silently lost. The message lists the keys allowed at that place. \
`fast-gate config explain <key>` describes each one.",
    next: Some("fast-gate help config-files"),
};

pub const WRONG_TYPE: Code = Code {
    id: "FG2011",
    exit: ExitClass::Usage,
    title: "a config value has the wrong type",
    explain: "The value is a different kind of value from the one the key takes, such as a string where \
a list of strings belongs. The message names both.",
    next: Some("fast-gate help config-files"),
};

pub const MISSING_KEY: Code = Code {
    id: "FG2012",
    exit: ExitClass::Usage,
    title: "a required config key is missing",
    explain: "The table needs this key and has no default for it, such as `paths` in a `[[rule]]` or \
`runner` in a target. The location points at the table.",
    next: Some("fast-gate help config-files"),
};

pub const BAD_VALUE: Code = Code {
    id: "FG2013",
    exit: ExitClass::Usage,
    title: "a config value is not allowed",
    explain: "The value has the right type but is not one the key accepts, such as an unknown `rung` or \
an empty list where at least one entry is needed. The message lists the allowed values when there is \
a fixed set.",
    next: Some("fast-gate help config-files"),
};

pub const BAD_DURATION: Code = Code {
    id: "FG2014",
    exit: ExitClass::Usage,
    title: "a duration is not valid",
    explain: "A duration is one or more whole numbers, each with a unit: `ms`, `s`, `m` or `h`, such as \
`30s`, `500ms` or `1m30s`. It must be more than zero.",
    next: Some("fast-gate help config-files"),
};

pub const RULE_ACTION: Code = Code {
    id: "FG2015",
    exit: ExitClass::Usage,
    title: "a rule needs exactly one of `owner` and `ignore`",
    explain: "A `[[rule]]` says what a matching path does: `owner = \"<name>\"` gives it to a target or a \
group, `ignore = true` says no check reads it. A rule with both, or with neither, does not say which.",
    next: Some("fast-gate help config-files"),
};

pub const GROUP_EDGES: Code = Code {
    id: "FG2016",
    exit: ExitClass::Usage,
    title: "a group needs exactly one of `reaches` and `selects`",
    explain: "A group either reaches names, which selection follows until nothing new is added, or \
selects targets directly, which it does not follow further. A group with both, or with neither, does \
not say which.",
    next: Some("fast-gate help config-files"),
};

pub const BAD_INCLUDE: Code = Code {
    id: "FG2017",
    exit: ExitClass::Usage,
    title: "an include is not valid",
    explain: "`project.include` lists paths and globs such as `fast-gate.d/*.toml`. Relative globs stay \
in the project. An explicit absolute or home-prefixed folder can hold external parts, and a link may \
not leave the include's root. A literal path must name a file. Parts merge in path order.",
    next: Some("fast-gate help config-files"),
};

pub const NOT_IN_INCLUDE: Code = Code {
    id: "FG2018",
    exit: ExitClass::Usage,
    title: "this key belongs only in fast-gate.toml",
    explain: "`[project]` names the project and its includes, so only the project file itself may set it. \
Only a project or its local TOML may choose config-dir. Project sections belong in the project files.",
    next: Some("fast-gate help config-files"),
};

pub const SET_TWICE: Code = Code {
    id: "FG2019",
    exit: ExitClass::Usage,
    title: "a key is set in two project files",
    explain: "The project file and its includes are one config split into parts, so each key is set in \
one of them only; which one should win is not written down. `[[rule]]` lists are the exception: they \
join, the project file's rules first. To override a value on purpose, use `fast-gate.extra.json`, \
the checkout-local `fast-gate.local.toml`, a `FASTGATE_*` variable or a flag.",
    next: Some("fast-gate help config-files"),
};

pub const BAD_NAME: Code = Code {
    id: "FG2020",
    exit: ExitClass::Usage,
    title: "a target or group name is not valid",
    explain: "A target or group name is ASCII letters, digits, `-` and `_`, and starts with a letter or a \
digit. Names that start with `@` are reserved for sets fast-gate defines, such as `@default`.",
    next: Some("fast-gate help config-files"),
};

pub const EMPTY_INCLUDE: Code = Code {
    id: "FG2021",
    exit: ExitClass::Usage,
    title: "an include glob matches no file",
    explain: "A glob in `project.include` matched no file, so it adds nothing. This is a warning: an \
empty folder of parts can be on purpose. Remove the glob if it is a leftover.",
    next: Some("fast-gate help config-files"),
};

pub const UNKNOWN_VARIABLE: Code = Code {
    id: "FG2023",
    exit: ExitClass::Usage,
    title: "a FASTGATE_ variable fast-gate does not read",
    explain: "A variable whose name starts with `FASTGATE_` is set, but no command reads it, so it \
changes nothing. It is most likely a misspelling, such as `FASTGATE_TEIR` for `FASTGATE_TIER`. \
`fast-gate config explain <key>` names the variable of each option. This is a warning.",
    next: Some("fast-gate help config-files"),
};

pub const SKIPPED_LINK: Code = Code {
    id: "FG2025",
    exit: ExitClass::Usage,
    title: "an include glob did not enter a linked folder",
    explain: "An include glob walks real folders only. A symbolic link to a folder is never entered, \
so a link loop cannot trap the walk and no link leads outside the project, and the files under it \
are not included. Name the real folder in the glob, or replace the link with the folder. This is a \
warning.",
    next: Some("fast-gate help config-files"),
};

pub const TRACKED_LOCAL: Code = Code {
    id: "FG2026",
    exit: ExitClass::Usage,
    title: "Git tracks the checkout-local config",
    explain: "The checkout-local file holds settings for one machine. Git should ignore it. \
Remove it from the index and keep the file in the checkout.",
    next: Some("fast-gate help config-files"),
};

pub const BAD_CONFIG_DIR: Code = Code {
    id: "FG2027",
    exit: ExitClass::Usage,
    title: "the machine settings directory is invalid",
    explain: "An explicit config-dir must name a directory containing a readable config.toml. A relative path starts from the project root, and ~/ starts from the user's home.",
    next: Some("fast-gate help config-files"),
};

pub const FILE_CONFIG_DIR: Code = Code {
    id: "FG2028",
    exit: ExitClass::Usage,
    title: "a project file chooses the machine settings folder",
    explain: "A project file may choose the machine settings folder. The message gives the file and line and the folder in use so you can check it before running a command.",
    next: Some("fast-gate help config-files"),
};

pub const MOVED_RESERVE: Code = Code {
    id: "FG2029",
    exit: ExitClass::Usage,
    title: "the moved machine settings contain a reserve",
    explain: "The reserve that protects the machine comes from the fast-gate home's config.toml. A reserve in another settings directory has no effect.",
    next: Some("fast-gate help config-files"),
};

pub const MULTIPLE_FILE_ROLES: Code = Code {
    id: "FG2031",
    exit: ExitClass::Usage,
    title: "one config file was used in more than one layer",
    explain: "A config file has one role, even when links give it several names. Keep the machine settings, project file, local override, extra JSON and included parts in distinct files.",
    next: Some("fast-gate help config-files"),
};

pub const UNKNOWN_OPTION: Code = Code {
    id: "FG2030",
    exit: ExitClass::Usage,
    title: "no config key has this name",
    explain: "`fast-gate config explain <key>` takes a dotted key such as `defaults.tier`, \
`rule.paths` or `target.<name>.reaches`. A name in angle brackets stands for any target or group name.",
    next: Some("fast-gate config show"),
};

pub const GLOBAL_WRITE: Code = Code {
    id: "FG2032",
    exit: ExitClass::CouldNotRun,
    title: "the global config could not be written",
    explain: "A command that saves a machine setting, such as the live view's theme, rewrites the \
global config.toml in fast-gate's home. It keeps the file's comments and every other key. The \
cause names the file and the step that failed; a file that does not parse is left as it is.",
    next: Some("fast-gate home status"),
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
    &GLOBAL_WRITE,
];
