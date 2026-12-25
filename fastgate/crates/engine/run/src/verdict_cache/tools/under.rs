//! What each `wrap` changes, asked once per phase for all targets and steps that start under it with
//! the same variables, in the same folder.

use super::super::inside::{Inside, Says, Under};
use super::{Answers, MAX_BYTES, command, shared};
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

#[derive(Default)]
pub(super) struct Wraps {
    asked: Mutex<BTreeMap<Place, Cell>>,
    moved: Mutex<Moved>,
    /// Each `wrap` that a look asked in a folder and that gave no answer.
    refused: Mutex<BTreeSet<(Vec<String>, PathBuf)>>,
}

impl Wraps {
    /// Opens every question again. Which variables move is known for good.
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
            let looked = match under.too_late(self, &digest) {
                Some(why) => Err(why),
                None => under.look(self, before),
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

    /// Notes that the time for the `wrap` of `under`, asked since `began`, ran out for the reason
    /// `why`.
    pub(in crate::verdict_cache) fn waited_for(
        &self,
        under: &Under<'_>,
        why: &str,
        began: Instant,
    ) {
        let question = self.digest_under(under);
        let (time, unsaid) = ((began, Instant::now()), String::new());
        self.waits().note((question, why), time, (unsaid, false));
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

impl crate::verdict_cache::Run<'_> {
    /// Whether the look at the target found that its `wrap` starts fastgate's own program on the
    /// files of this run, or `None` when no look asked.
    pub(crate) fn leads_back(&self, name: &str) -> Option<bool> {
        if let Some(pending) = self.pending.get(name) {
            return Some(pending.before.leads_back);
        }
        let run = self.loaded.config.runs.get(name)?;
        let cwd = run.cwd.as_deref().unwrap_or(&self.loaded.root);
        self.answers.refused_wrap(&run.wrap, cwd).then_some(false)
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
