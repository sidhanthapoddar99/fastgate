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
    collect_tools(root, search, words, &mut names)?;
    Ok(names)
}

/// Preserve the known names even if a later operand makes the full
/// discovery incomplete. Only a run-local generation can use that subset.
pub(crate) fn collect_tools(
    root: &std::path::Path,
    search: &std::ffi::OsStr,
    words: &[String],
    names: &mut BTreeSet<String>,
) -> Result<(), String> {
    inspect(root, search, words, names, super::super::DEEPEST)
}

fn wrappers(words: &[String], names: &mut BTreeSet<String>) -> Result<(), String> {
    let result = argv::wrapped(words, names);
    if result.is_err()
        && let Some(tool) = argv::program(words).first()
    {
        names.insert(tool.clone());
    }
    result
}

fn inspect(
    root: &std::path::Path,
    search: &std::ffi::OsStr,
    words: &[String],
    names: &mut BTreeSet<String>,
    depth: u8,
) -> Result<(), String> {
    let mut complete = wrappers(words, names);
    let Some(body) = shell_source(words) else {
        return complete;
    };

    let parsed = shell::parse_with_settings(body);
    let unstable =
        "resource shell commands must keep the project directory and tool search path fixed";
    if parsed.unknown
        || !parsed.computed.is_empty()
        || parsed.settings.iter().any(|s| s.starts_with("PATH="))
    {
        complete = Err(unstable.into());
    }
    for call in parsed.calls {
        let inner = argv::program(&call.words);
        if inner.first().is_some_and(|cmd| {
            matches!(
                cmd.as_str(),
                "cd" | "pushd" | "popd" | "eval" | "." | "source" | "alias" | "hash" | "builtin"
            )
        }) || shell_source(inner).is_some()
            || call.words.iter().any(|s| s.starts_with("PATH="))
        {
            complete = Err(unstable.into());
        }
        if depth > 0 && shell_source(inner).is_some() {
            // A nested shell remains ineligible for replay. Retain any
            // executable evidence it does supply for this live handoff.
            let _ = inspect(root, search, &call.words, names, depth - 1);
        } else {
            complete = complete.and(wrappers(&call.words, names));
        }
        if let Some(tool) = call.words.first()
            && (!shell_builtin(tool)
                || fastgate_base::executable::which(root, search, tool).is_some())
        {
            names.insert(tool.clone());
        }
    }
    complete
}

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
