//! What `mise` starts for a program, told from the folders that it lists.
//!
//! `mise which <name>` names the first folder of `mise bin-paths` that holds `<name>` as a program,
//! so one question settles all of them. A look before a run asks for the folders alone. It never
//! guesses which config files, variables or installs mise reads: a change of any of them that
//! matters changes the list or what the folders hold.
//!
//! This is mise's rule and not its answer, so no pass rests on the rule alone. The look after a run
//! asks mise for each program itself, and stores no pass where one answer is another. The key holds
//! mise's own program, so a pass answers only for the very mise that kept to the rule.

use super::NO_ANSWER;
use super::shared::is_manager_which;
use crate::language::ToolQuery;
use fastgate_base::fs::inspect::Identity;
use fastgate_cache::declared::{in_folders, lists_folders};
use sha2::{Digest, Sha256};
use std::path::Path;

/// The question whose answer settles `query`, when `query` asks mise for a program.
pub(super) fn folders_of(query: &ToolQuery) -> Option<ToolQuery> {
    (is_manager_which(query) && lists_folders(Path::new(&query.program)))
        .then(|| ToolQuery::new(&query.program, ["bin-paths"], &query.cwd))
}

/// What `query` answers when mise lists `folders`, or `None` when they cannot tell.
pub(super) fn foretold(query: &ToolQuery, folders: &str) -> Option<Result<String, String>> {
    let found = in_folders(folders, query.args.get(1)?)?;
    let asked = || format!("`{} {}` {NO_ANSWER}", query.program, query.args.join(" "));
    Some(match found {
        Some(program) => Ok(program.into_os_string().into_string().ok()?),
        None => Err(asked()),
    })
}

/// Why the answer `said` after a run is another than the one `foretold` before it, or `None` when
/// both name the same program or none. A question that failed otherwise gave no answer.
pub(super) fn differs(
    query: &ToolQuery,
    foretold: &Result<String, String>,
    said: &Result<String, String>,
) -> Option<String> {
    let named = |answer: &Result<String, String>| match answer {
        Ok(program) if Path::new(program.trim()).is_absolute() => format!("`{}`", program.trim()),
        Ok(_) => "something else".to_owned(),
        Err(_) => "no program".to_owned(),
    };
    let failed = matches!(said, Err(why) if !why.ends_with(NO_ANSWER));
    let (before, now) = (named(foretold), named(said));
    (!failed && before != now).then(|| {
        let asked = format!("{} {}", query.program, query.args.join(" "));
        format!("after the run `{asked}` names {now}, and before it mise's folders gave {before}")
    })
}

/// The state of mise's own program, for a key that has no other place for it.
pub(in crate::verdict_cache) fn identity(manager: &Path) -> Option<String> {
    let resolved = fastgate_base::path::resolve_guarded(manager)?;
    let state = Identity::from_path(&resolved, &std::fs::metadata(&resolved).ok()?).ok()?;
    let state = serde_json::to_vec(&(resolved, state)).ok()?;
    Some(fastgate_base::hex::encode(Sha256::digest(state)))
}

#[cfg(all(test, unix))]
mod tests;
