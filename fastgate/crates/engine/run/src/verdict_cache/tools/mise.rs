//! The questions to mise that are not about one program: which config files it reads, and from there
//! whether it sets variables.

use super::{Answers, manager_choice};
use crate::language::ToolQuery;
use fastgate_cache::declared::lists_folders;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::Path;

/// The question that has the config files which `mise` reads in `cwd` for an answer, and after them the
/// files that it takes variables from.
pub(in crate::verdict_cache) fn configs(mise: &str, cwd: &Path) -> ToolQuery {
    ToolQuery::new(mise, ["config", "ls", "--json"], cwd)
}

pub(super) fn lists_configs(query: &ToolQuery) -> bool {
    query.args == ["config", "ls", "--json"] && lists_folders(Path::new(&query.program))
}

impl Answers {
    /// Which file the version manager `manager` starts for `name` in `cwd`. While mise answers the first
    /// of these questions, it lists its config files too, so that no look waits for them later.
    pub(in crate::verdict_cache) fn choice(
        &self,
        (manager, name): (&Path, &str),
        cwd: &Path,
        (effective, env): (&[(OsString, OsString)], &BTreeMap<String, String>),
    ) -> Result<Option<String>, String> {
        let ask = |query: &ToolQuery| self.ask(query, effective, env);
        let choose = || manager_choice((manager, name), cwd, ask);
        let lists = lists_folders(manager).then(|| configs(&manager.to_string_lossy(), cwd));
        let known = |lists: &ToolQuery| self.mises(cwd, effective).contains(&lists.program);
        match lists.filter(|lists| !known(lists)) {
            Some(lists) => std::thread::scope(|both| {
                both.spawn(|| ask(&lists));
                choose()
            }),
            None => choose(),
        }
    }

    /// Each mise that this look asked for a program in `cwd` with the variables `effective`.
    pub(in crate::verdict_cache) fn mises(
        &self,
        cwd: &Path,
        effective: &[(OsString, OsString)],
    ) -> Vec<String> {
        let local = self.local.lock();
        let local = local.unwrap_or_else(std::sync::PoisonError::into_inner);
        let asked = local.keys().filter(|(query, _)| lists_configs(query));
        let asked = asked.filter(|(query, with)| query.cwd == cwd && with == effective);
        asked.map(|(query, _)| query.program.clone()).collect()
    }
}
