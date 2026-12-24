//! What `mise` starts for a program, told from the folders that it lists.
//!
//! `mise which <name>` names the first folder of `mise bin-paths` that holds `<name>` as a program,
//! so one question settles all of them. A look before a run asks for the folders alone. It never
//! guesses which config files, variables or installs mise reads: a change of any of them that
//! matters changes the list or what the folders hold.
//!
//! This is mise's rule and not its answer, so no pass rests on the rule alone. The look after a run
//! asks mise for each program itself and for its folders, and stores no pass where the two differ.
//! While all that the two rest on stays the same, their first agreement stands for the later ones.
//! The key holds mise's own program, so a pass answers only for the very mise that kept to the rule.

use super::NO_ANSWER;
use super::shared::is_manager_which;
use crate::language::ToolQuery;
use fastgate_base::fs::inspect::Identity;
use fastgate_cache::declared::{in_folders, lists_folders, manager_reads};
use fastgate_store::CaseKeys;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::Path;

/// The question whose answer settles `query`, when `query` asks mise for a program.
pub(super) fn folders_of(query: &ToolQuery) -> Option<ToolQuery> {
    (is_manager_which(query) && lists_folders(Path::new(&query.program)))
        .then(|| folders(&query.program, &query.cwd))
}

/// The question that has the folders of the tools which `mise` uses in `cwd` for an answer.
pub(super) fn folders(mise: &str, cwd: &Path) -> ToolQuery {
    ToolQuery::new(mise, ["bin-paths"], cwd)
}

/// What `query` answers when mise lists `folders`, or `None` when they cannot tell.
pub(super) fn given(query: &ToolQuery, folders: &str) -> Option<Result<String, String>> {
    let found = in_folders(folders, query.args.get(1)?)?;
    let asked = || format!("`{} {}` {NO_ANSWER}", query.program, query.args.join(" "));
    Some(match found {
        Some(program) => Ok(program.into_os_string().into_string().ok()?),
        None => Err(asked()),
    })
}

/// Why the answer `said` after a run is another than the one `given` by the folders, or `None` when
/// both name the same program or none. A question that failed otherwise gave no answer.
pub(super) fn differs(
    query: &ToolQuery,
    given: &Result<String, String>,
    said: &Result<String, String>,
) -> Option<String> {
    let named = |answer: &Result<String, String>| match answer {
        Ok(program) if Path::new(program.trim()).is_absolute() => format!("`{}`", program.trim()),
        Ok(_) => "something else".to_owned(),
        Err(_) => "no program".to_owned(),
    };
    let failed = failed(said);
    let (given, said) = (named(given), named(said));
    (!failed && given != said).then(|| {
        let asked = format!("{} {}", query.program, query.args.join(" "));
        format!("after the run `{asked}` names {said}, and mise's folders give {given}")
    })
}

/// Whether the question itself failed, so what it `said` names neither a program nor none.
pub(super) fn failed(said: &Result<String, String>) -> bool {
    matches!(said, Err(why) if !why.ends_with(NO_ANSWER))
}

/// The question that names each tool mise uses here, with its version and its folder. A tool can
/// have a program in a folder that `bin-paths` leaves out, such as one whose name cannot stand on a
/// search path, and `which` still finds it there.
pub(super) fn tools_of(query: &ToolQuery) -> ToolQuery {
    ToolQuery::new(&query.program, ["ls", "--current", "--json"], &query.cwd)
}

/// The mark of all that mise's answer to `query` and the one `given` by its `folders` rest on: its own
/// program, the folder it is asked from, the variables it reads in `env`, its folders, its `tools` and
/// what the folders hold now. `None` when one of them cannot be told, so nothing is known of it.
pub(super) fn mark(
    keys: &CaseKeys,
    query: &ToolQuery,
    env: &BTreeMap<String, String>,
    (folders, tools): (&str, &str),
    given: &Result<String, String>,
) -> Option<String> {
    let variables: BTreeMap<_, _> = env.iter().filter(|(name, _)| manager_reads(name)).collect();
    let facts = (
        (identity(Path::new(&query.program))?, &query.cwd, variables),
        (folders, tools),
        (query.args.get(1)?, given.as_ref().ok()),
    );
    let digest = Sha256::digest(serde_json::to_vec(&facts).ok()?).into();
    Some(fastgate_base::hex::encode(keys.for_result(&digest)))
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
