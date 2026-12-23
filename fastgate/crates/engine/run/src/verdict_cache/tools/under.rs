//! What each `wrap` changes, asked once per phase for all targets and steps that start under it with
//! the same variables, in the same folder.

use super::super::inside::{Inside, Under};
use super::{Answers, LIMIT, MAX_BYTES, command, shared};
use crate::language::ToolQuery;
use fastgate_base::env::ASK_ONLY;
use fastgate_exec::process::owned;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Instant;

type Place = (Vec<String>, PathBuf, Vec<(OsString, OsString)>);
type Cell = Arc<OnceLock<Result<Arc<Inside>, String>>>;
/// By the digest of the question, the variables that get another value at each start, for each
/// question that was asked twice to tell.
pub(super) type Moved = BTreeMap<String, BTreeSet<String>>;

#[derive(Default)]
pub(super) struct Wraps {
    asked: Mutex<BTreeMap<Place, Cell>>,
    moved: Mutex<Moved>,
}

impl Wraps {
    /// Opens every question again. Which variables move is known for good.
    pub(super) fn forget(&mut self) {
        let asked = self.asked.get_mut();
        asked.unwrap_or_else(PoisonError::into_inner).clear();
    }

    pub(super) fn moved(&self) -> Moved {
        let moved = self.moved.lock();
        moved.unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Takes over what the coordinator of this run learned.
    pub(super) fn moved_before(&mut self, before: Moved) {
        let moved = self.moved.get_mut();
        moved.unwrap_or_else(PoisonError::into_inner).extend(before);
    }
}

impl Answers {
    /// What the `wrap` of `under` changes, or why nobody can tell.
    pub(in crate::verdict_cache) fn inside(
        &self,
        under: &Under<'_>,
    ) -> Result<Arc<Inside>, String> {
        let effective = &under.launch.effective;
        let place = (under.wrap.to_vec(), under.cwd.to_owned(), effective.clone());
        let cell = {
            let asked = self.wraps.asked.lock();
            let mut asked = asked.unwrap_or_else(PoisonError::into_inner);
            Arc::clone(asked.entry(place).or_default())
        };
        cell.get_or_init(|| {
            let digest = self.digest_under(under);
            let moved = || {
                self.wraps
                    .moved
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
            };
            let before = moved().get(&digest).cloned();
            let (inside, twice) = under.look(self, before)?;
            if twice {
                moved().insert(digest, inside.moved().clone());
            }
            Ok(Arc::new(inside))
        })
        .clone()
    }

    /// The digest that names the `wrap` of `under` with its folder and its variables.
    pub(super) fn digest_under(&self, under: &Under<'_>) -> String {
        let query = ToolQuery::new("", under.wrap.iter().cloned(), under.cwd);
        shared::key_digest(&self.keys, &query, &under.launch.effective)
    }

    /// Starts `query`, a question under a `wrap`, in the environment `env`, with `input` on stdin. A
    /// stop of the run ends it with all that it started. Gives what it printed, which no message may
    /// hold. When it fails, nobody knows the values that its `wrap` sets, so what
    /// it wrote to stderr is not told either.
    pub(in crate::verdict_cache) fn start_wrap(
        &self,
        query: &ToolQuery,
        env: &BTreeMap<String, String>,
        input: &str,
    ) -> Option<String> {
        let _tools = fastgate_base::trace::span("cache_tool_probe");
        let mut command = command(query, env, None);
        command.envs(ASK_ONLY);
        let end = Instant::now() + LIMIT;
        let printed = owned::answered_aside(&mut command, input.as_bytes(), MAX_BYTES, end);
        String::from_utf8(printed.ok()??).ok()
    }
}
