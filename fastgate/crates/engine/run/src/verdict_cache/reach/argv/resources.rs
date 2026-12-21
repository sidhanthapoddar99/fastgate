//! Resolve lifecycle commands from the same words for reuse and stop.
use super::super::{argv, shell};
use std::collections::BTreeSet;

pub(crate) fn shell_source(words: &[String]) -> Option<&str> {
    match argv::action(argv::program(words)) {
        argv::Action::Shell(body) => Some(body),
        _ => None,
    }
}

/// Only an actual shell command can bypass external lookup. In particular
/// an unresolved command is not evidence that it is a builtin.
fn shell_builtin(name: &str) -> bool {
    const BUILTINS: &[&str] = &[
        ":", "break", "continue", "exec", "exit", "export", "readonly", "return", "set", "shift",
        "times", "trap", "unset", "command", "getopts", "read", "umask", "wait", "ulimit", "type",
        "jobs", "fg", "bg", "true", "false", "echo", "printf", "[", "test", "pwd", "kill",
    ];
    BUILTINS.contains(&name)
}

/// Resolve the same executable names for the pass and for private replay.
/// Wrapped tools must always resolve, even if they share a builtin's name.
pub(crate) fn inner_tools(
    root: &std::path::Path,
    search: &std::ffi::OsStr,
    words: &[String],
) -> Result<BTreeSet<String>, String> {
    let mut names = BTreeSet::new();
    collect_tools(
        root,
        search.to_str().ok_or("invalid resource PATH")?,
        words,
        &mut names,
    )?;
    Ok(names.into_iter().map(|(_, name)| name).collect())
}

mod lookup;
pub(crate) use lookup::collect_tools;

/// File operands that an interpreter executes, distinct from the data
/// arguments following a verified script.
pub(crate) fn resource_scripts(words: &[String]) -> Result<Vec<&str>, String> {
    let program = argv::program(words);
    let Some(tool) = program.first() else {
        return Ok(Vec::new());
    };
    if tool.is_empty() || tool.contains('$') {
        return Err("stop must use a fixed program".into());
    }
    let mut scripts = argv::preloads(program);
    if let argv::Action::Script(path) = argv::action(program) {
        scripts.push(path);
    }
    Ok(scripts)
}

/// Use the same shell parser for literal resource arguments as for target commands.
pub(crate) fn resource_calls(argv: &[String]) -> Vec<Vec<String>> {
    let program = argv::program(argv);
    if let argv::Action::Shell(body) = argv::action(program) {
        let parsed = shell::parse(body);
        let mut calls: Vec<_> = parsed.calls.into_iter().map(|call| call.words).collect();
        calls.push(parsed.possible);
        calls
    } else {
        vec![program.to_vec()]
    }
}
