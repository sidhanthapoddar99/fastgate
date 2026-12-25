//! What the version managers answer to one look at the recipes, each question once.

use super::{AnswerCell, Asked, LIMIT, manager_choice, run, toolchain, toolset};
use crate::language::ToolQuery;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

/// By the question and the variables of the block that asks it. The rules that spare a question are
/// those of [`toolset`] and [`toolchain`].
#[derive(Default)]
pub(crate) struct Managers {
    said: Mutex<BTreeMap<Asked, AnswerCell>>,
    ran: bool,
}

impl Managers {
    /// The managers for a look after a command, which can have changed what they start. Each one is
    /// asked for the program itself then. Where that is another one than its folders gave before,
    /// the key of the block is another one too, and nothing of it is kept.
    pub(crate) fn after_a_command() -> Self {
        Self {
            ran: true,
            ..Self::default()
        }
    }

    /// Which file `manager` starts for `name` in `cwd` with the variables `env`.
    pub(crate) fn choice(
        &self,
        choice: (&Path, &str),
        cwd: &Path,
        env: &BTreeMap<String, String>,
    ) -> Result<Option<String>, String> {
        manager_choice(choice, cwd, |query| self.ask(query, env))
    }

    fn ask(&self, query: &ToolQuery, env: &BTreeMap<String, String>) -> Result<String, String> {
        let given = env.iter().map(|(name, value)| (name.into(), value.into()));
        let given: Vec<(OsString, OsString)> = given.collect();
        let cell = {
            let mut said = self.said.lock().unwrap_or_else(PoisonError::into_inner);
            Arc::clone(said.entry((query.clone(), given)).or_default())
        };
        let answer = cell.get_or_init(|| match self.settled(query, env) {
            Some(answer) => answer,
            None => run(query, env, LIMIT),
        });
        answer.clone()
    }

    /// The answer to `query` that the one to another question gives.
    fn settled(
        &self,
        query: &ToolQuery,
        env: &BTreeMap<String, String>,
    ) -> Option<Result<String, String>> {
        if let Some(compiler) = toolchain::compiler_of(query) {
            let compiler = self.ask(&compiler, env).ok()?;
            return toolchain::beside(query, &compiler).map(Ok);
        }
        let folders = toolset::folders_of(query).filter(|_| !self.ran)?;
        toolset::given(query, &self.ask(&folders, env).ok()?)
    }
}

#[cfg(all(test, unix))]
mod tests;
