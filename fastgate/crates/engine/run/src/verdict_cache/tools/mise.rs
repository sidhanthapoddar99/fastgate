//! The questions to mise that are not about one program: which config files it reads, and from there
//! whether it sets variables.

use super::missing::Said;
use super::{Answers, choice_query, manager_choice, toolset};
use crate::language::ToolQuery;
use fastgate_cache::declared::lists_folders;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::Path;
use std::process::ExitStatus;

/// How the reason ends when mise is too old to list its config files as JSON.
pub(super) const TOO_OLD: &str = "is no question that this release of mise knows";

/// The question that has the config files which `mise` reads in `cwd` for an answer, and after them the
/// files that it takes variables from.
fn configs(mise: &str, cwd: &Path) -> ToolQuery {
    ToolQuery::new(mise, ["config", "ls", "--json"], cwd)
}

pub(super) fn lists_configs(query: &ToolQuery) -> bool {
    query.args == ["config", "ls", "--json"] && lists_folders(Path::new(&query.program))
}

pub(super) fn is_mise_folders(query: &ToolQuery) -> bool {
    query.args == ["bin-paths"] && lists_folders(Path::new(&query.program))
}

pub(super) fn is_mise_ls(query: &ToolQuery) -> bool {
    query.args == ["ls", "--current", "--json"] && lists_folders(Path::new(&query.program))
}

/// Whether mise ended with `status` and `said` this because it does not know the question of
/// [`configs`], as before 2024.10.8. Every other failure says nothing about its release.
pub(super) fn is_too_old(status: ExitStatus, said: &Said) -> bool {
    status.code() == Some(2) && said.has("error: unexpected argument '--json'")
}

/// The config file that a `line` of mise names because nobody has trusted it yet, as both a shim and
/// each question say it.
pub(super) fn untrusted(line: &[u8]) -> Option<String> {
    let mut text = String::new();
    fastgate_base::plain::line(&String::from_utf8_lossy(line), &mut text);
    let (_, file) = text.split_once("Config files in ")?;
    let (file, _) = file.rsplit_once(" are not trusted")?;
    Some(file.to_owned())
}

impl Answers {
    /// The config files that `mise` lists in `cwd`, or `None` when it is too old for the question.
    pub(in crate::verdict_cache) fn mise_configs(
        &self,
        mise: &str,
        cwd: &Path,
        (effective, env): (&[(OsString, OsString)], &BTreeMap<String, String>),
    ) -> Result<Option<String>, String> {
        match self.ask(&configs(mise, cwd), effective, env) {
            Err(why) if why.ends_with(TOO_OLD) => Ok(None),
            listed => listed.map(Some),
        }
    }

    /// The folder of each tool that `mise` uses in `cwd`, one on each line. A look that asked mise for
    /// a program has them already.
    pub(in crate::verdict_cache) fn mise_folders(
        &self,
        mise: &str,
        cwd: &Path,
        (effective, env): (&[(OsString, OsString)], &BTreeMap<String, String>),
    ) -> Result<String, String> {
        self.ask(&toolset::folders(mise, cwd), effective, env)
    }

    /// The deciding folder for `mise` starting from `cwd`: the highest ancestor whose config files
    /// govern `cwd` identically, or `cwd` itself if any config file is cwd-sensitive or unsure.
    pub(in crate::verdict_cache) fn mise_effective_cwd(
        &self,
        mise: &str,
        cwd: &Path,
        (effective, env): (&[(OsString, OsString)], &BTreeMap<String, String>),
    ) -> std::path::PathBuf {
        let anchor = self.places.mise_anchor(cwd, env);
        if anchor == cwd {
            return anchor;
        }
        let key = (mise.to_owned(), anchor.clone(), effective.to_vec());
        let cell = {
            let mut safe = self
                .mise_safe
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            std::sync::Arc::clone(safe.entry(key).or_default())
        };
        let ok = *cell.get_or_init(|| {
            matches!(
                self.mise_configs(mise, &anchor, (effective, env)),
                Ok(Some(answer)) if crate::verdict_cache::mise::listed_cwd_safe(&answer, env)
            )
        });
        if ok { anchor } else { cwd.to_owned() }
    }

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
        let anchor = lists_folders(manager).then(|| self.places.mise_anchor(cwd, env));
        let lists = anchor
            .as_deref()
            .map(|dir| configs(&manager.to_string_lossy(), dir));
        let known = |lists: &ToolQuery| self.mises(&lists.cwd, effective).contains(&lists.program);
        match lists.filter(|lists| !known(lists)) {
            Some(lists) => std::thread::scope(|both| {
                both.spawn(|| ask(&lists));
                choose()
            }),
            None => choose(),
        }
    }

    /// Whether nobody asked for this [`Self::choice`] in this phase before. The one that is told so
    /// asks next, so everyone after it only takes the answer.
    pub(in crate::verdict_cache) fn is_first(
        &self,
        choice: (&Path, &str),
        cwd: &Path,
        effective: &[(OsString, OsString)],
    ) -> bool {
        let asked = (choice_query(choice, cwd), effective.to_vec());
        let local = self.local.lock();
        let mut local = local.unwrap_or_else(std::sync::PoisonError::into_inner);
        let is_new = !local.contains_key(&asked);
        local.entry(asked).or_default();
        is_new
    }

    /// Each mise that this look asked for its config files in `cwd` with the variables `effective`.
    fn mises(&self, cwd: &Path, effective: &[(OsString, OsString)]) -> Vec<String> {
        let local = self.local.lock();
        let local = local.unwrap_or_else(std::sync::PoisonError::into_inner);
        let asked = local.keys().filter(|(query, _)| lists_configs(query));
        let asked = asked.filter(|(query, with)| query.cwd == cwd && with == effective);
        asked.map(|(query, _)| query.program.clone()).collect()
    }
}
