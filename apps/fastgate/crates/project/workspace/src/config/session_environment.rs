//! Inherited terminal and shell state that is removed before a run can execute.

use std::ffi::OsStr;

const BUILTIN: &[&str] = &[
    "HC_SCOPE",
    "HC_TERMINAL_ID",
    "OSC7577_TOKEN",
    "ITERM_SESSION_ID",
    "KITTY_WINDOW_ID",
    "TERM_SESSION_ID",
    "WEZTERM_PANE",
    "WT_SESSION",
    "OLDPWD",
    "SHLVL",
    "INVOCATION_ID",
    "_P9K_SSH_TTY",
    "__MISE_SESSION",
    "__MISE_ZSH_ACTIVATE_PATH",
];

#[cfg(feature = "schema")]
const NAME: &str = r"^[A-Za-z_][A-Za-z0-9_]*$";
const RESERVED: &[&str] = &["HOME", "PATH"];
const RESERVED_PREFIXES: &[&str] = &[fastgate_base::env::PREFIX, "FG_", "GIT_", "LD_", "XDG_"];

pub fn strips(name: &OsStr, extra: &[String]) -> bool {
    name.to_str()
        .is_some_and(|name| BUILTIN.contains(&name) || extra.iter().any(|item| item == name))
}

pub fn is_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes
        .next()
        .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

pub(in crate::config) fn can_strip(name: &str) -> bool {
    is_name(name)
        && !RESERVED.contains(&name)
        && !RESERVED_PREFIXES
            .iter()
            .any(|prefix| name.starts_with(prefix))
}

#[cfg(feature = "schema")]
pub(in crate::config) fn schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    let reserved = [
        format!("^({})$", RESERVED.join("|")),
        format!("^({})", RESERVED_PREFIXES.join("|")),
    ];
    schemars::json_schema!({
        "type": "array",
        "default": [],
        "items": {
            "type": "string",
            "pattern": NAME,
            "not": { "pattern": reserved.join("|") }
        }
    })
}
