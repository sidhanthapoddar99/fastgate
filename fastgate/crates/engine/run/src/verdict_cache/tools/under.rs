//! What each `wrap` changes, asked once per phase for all targets and steps that start under it with
//! the same variables, in the same folder. One that did not answer in time is not asked again in any
//! process of the run until a command ran, because each look would wait as long for it. No later run
//! knows of that.

use super::super::inside::{Inside, Says, Under};
use super::{Answers, LIMIT, MAX_BYTES, command, shared};
use crate::language::ToolQuery;
use fastgate_base::env::ASK_ONLY;
use fastgate_exec::process::owned;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

/// The words of a `wrap`, its folder and its variables, and whether mise says what it sets.
type Place = (Vec<String>, PathBuf, Vec<(OsString, OsString)>, bool);
type Cell = Arc<OnceLock<Result<Arc<Inside>, String>>>;
/// By the digest of the question, the variables that get another value at each start, for each
/// question that was asked twice to tell.
pub(super) type Moved = BTreeMap<String, BTreeSet<String>>;
/// The digests of the questions that got no answer in time.
pub(super) type Waited = BTreeSet<String>;

/// How long a `wrap` may take to answer a look. In a test build, `FG_TEST_WRAP_LIMIT_MS` says so.
pub(super) fn limit() -> Duration {
    #[cfg(feature = "test-sample")]
    if let Ok(ms) = std::env::var("FG_TEST_WRAP_LIMIT_MS") {
        return Duration::from_millis(ms.parse().expect("a number of milliseconds"));
    }
    LIMIT
}

#[derive(Default)]
pub(super) struct Wraps {
    asked: Mutex<BTreeMap<Place, Cell>>,
    moved: Mutex<Moved>,
    /// Each `wrap` that a look asked in a folder and that gave no answer.
    refused: Mutex<BTreeSet<(Vec<String>, PathBuf)>>,
    waited: Mutex<Waited>,
}

impl Wraps {
    /// Opens every question again but those that this run waited for in vain. Which variables move is
    /// known for good.
    pub(super) fn forget(&mut self) {
        let asked = self.asked.get_mut();
        asked.unwrap_or_else(PoisonError::into_inner).clear();
    }

    /// As [`Self::forget`], for a second look that no command came before. What mise sets is then as
    /// well known as what it starts.
    pub(super) fn forget_but_mise(&mut self) {
        let asked = self.asked.get_mut();
        let asked = asked.unwrap_or_else(PoisonError::into_inner);
        asked.retain(|(_, _, _, by_mise), _| *by_mise);
    }

    /// As [`Self::forget`], once a command ran, which may have made what a `wrap` waited for.
    pub(super) fn reopen(&mut self) {
        self.forget();
        let waited = self.waited.get_mut();
        waited.unwrap_or_else(PoisonError::into_inner).clear();
    }

    pub(super) fn waited(&self) -> Waited {
        let waited = self.waited.lock();
        waited.unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Takes over what an earlier look of this run waited for in vain.
    pub(super) fn waited_before(&mut self, before: Waited) {
        let waited = self.waited.get_mut();
        waited
            .unwrap_or_else(PoisonError::into_inner)
            .extend(before);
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
        let by_mise = matches!(under.says, Says::Mise(_));
        let (wrap, cwd) = (under.wrap.to_vec(), under.cwd.to_owned());
        let place = (wrap, cwd, effective.clone(), by_mise);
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
            let looked = match self.wraps.waited().contains(&digest) {
                true => Err(under.too_late(self)),
                false => under.look(self, before),
            };
            let looked = looked.inspect_err(|_| {
                let refused = self.wraps.refused.lock();
                let mut refused = refused.unwrap_or_else(PoisonError::into_inner);
                refused.insert((under.wrap.to_vec(), under.cwd.to_owned()));
            });
            let (inside, twice) = looked?;
            if twice {
                moved().insert(digest, inside.moved().clone());
            }
            Ok(Arc::new(inside))
        })
        .clone()
    }

    /// Notes that the time for the `wrap` of `under` ran out.
    pub(in crate::verdict_cache) fn waited_for(&self, under: &Under<'_>) {
        let digest = self.digest_under(under);
        let waited = self.wraps.waited.lock();
        waited
            .unwrap_or_else(PoisonError::into_inner)
            .insert(digest);
    }

    /// The digest that names the `wrap` of `under` with its folder and its variables.
    pub(super) fn digest_under(&self, under: &Under<'_>) -> String {
        let query = ToolQuery::new("", under.wrap.iter().cloned(), under.cwd);
        shared::key_digest(&self.keys, &query, &under.launch.effective)
    }

    /// Whether a look at this `wrap` in this folder got no answer that a key can hold.
    pub(in crate::verdict_cache) fn refused_wrap(&self, wrap: &[String], cwd: &Path) -> bool {
        let refused = self.wraps.refused.lock();
        let refused = refused.unwrap_or_else(PoisonError::into_inner);
        refused.contains(&(wrap.to_vec(), cwd.to_owned()))
    }
}

/// Starts `query`, a question under a `wrap`, in the environment `env`, with `input` on stdin, for at
/// most `limit`. A stop of the run ends it with all that it started. Gives what it printed, which no
/// message may hold. When it fails, nobody knows the values that its `wrap` sets, so what it wrote to
/// stderr is not told either. An error of the kind `TimedOut` says that the time ran out.
pub(in crate::verdict_cache) fn start_wrap(
    query: &ToolQuery,
    env: &BTreeMap<String, String>,
    (input, limit): (&str, Duration),
) -> io::Result<Option<String>> {
    let _tools = fastgate_base::trace::span("cache_tool_probe");
    let mut command = command(query, env, None);
    command.envs(ASK_ONLY);
    let end = Instant::now() + limit;
    let printed = owned::answered_aside(&mut command, input.as_bytes(), MAX_BYTES, end);
    Ok(printed?.and_then(|printed| String::from_utf8(printed).ok()))
}
