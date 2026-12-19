//! A short question to a target's own tool, such as its version or what it runs.

use super::Launcher;
use crate::language::ToolQuery;
use crate::verdict_cache::{Probes, ask_tool};
use std::collections::BTreeMap;
use std::time::Duration;

impl Launcher {
    /// What `argv` printed on stdout, asked as a plain child of this process in the target's
    /// environment and folder, because such a question ends in milliseconds and a supervised child
    /// costs tens of them. A plain child stays in this process's unit, so the run's memory cap and
    /// retirement still cover it. `None` under a wrapper, which decides where the program lives,
    /// with a setting that is not text, and when the question fails: the caller then asks under the
    /// target's guard, whose log and error keep what the program said.
    pub fn ask_plainly(&self, argv: &[String], cap: Duration) -> Option<String> {
        let (program, args) = argv.split_first()?;
        let query = ToolQuery::new(program, args, &self.root);
        self.ask_with(&query, cap, None)
    }

    pub(crate) fn ask_with(
        &self,
        query: &ToolQuery,
        cap: Duration,
        probes: Option<&Probes<'_>>,
    ) -> Option<String> {
        let env = self.plain_query_env(query)?;
        probes
            .and_then(|seen| seen.get(query, &env))
            .or_else(|| ask_tool(query, &env, cap).ok())
    }

    pub(crate) fn cached_probe(
        &self,
        query: &ToolQuery,
        probes: Option<&Probes<'_>>,
        ignore_added: &[&str],
    ) -> Option<String> {
        let env = self.plain_query_env(query)?;
        probes?.get_ignoring(query, &env, ignore_added)
    }

    fn plain_query_env(&self, query: &ToolQuery) -> Option<BTreeMap<String, String>> {
        if !self.wrap.is_empty() || query.cwd != self.root {
            return None;
        }
        let text = |(name, value): (std::ffi::OsString, std::ffi::OsString)| {
            Some((name.into_string().ok()?, value.into_string().ok()?))
        };
        self.tool_environment(|_| true)
            .into_iter()
            .map(text)
            .collect()
    }
}

#[cfg(all(test, unix))]
mod tests;
