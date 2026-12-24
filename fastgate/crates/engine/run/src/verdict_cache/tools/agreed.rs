//! What the look after a run knows of earlier answers of mise, and what it learns.

use super::{Answers, toolset};
use crate::language::ToolQuery;
use fastgate_cache::ordinary::Agreed;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, SystemTime};

#[derive(Default)]
pub(super) struct Marks {
    known: Agreed,
    /// Those that this look used or made.
    seen: Mutex<Agreed>,
}

impl Marks {
    pub(super) fn new(known: Agreed) -> Self {
        let seen = Mutex::default();
        Self { known, seen }
    }

    /// All that this look rested on, when some of it is new.
    pub(super) fn seen(&self) -> Option<Agreed> {
        let seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        let new = seen.keys().any(|mark| !self.known.contains_key(mark));
        new.then(|| seen.clone())
    }

    /// Whether mise was asked for the facts of `mark` before.
    pub(super) fn holds(&self, mark: &str) -> bool {
        let Some(asked) = self.known.get(mark) else {
            return false;
        };
        self.see(mark.to_owned(), *asked);
        true
    }

    /// Notes that mise was asked now for the facts of `mark`.
    pub(super) fn add(&self, mark: String) {
        if let Some((now, _)) = fastgate_base::time::unix(SystemTime::now()) {
            self.see(mark, now);
        }
    }

    fn see(&self, mark: String, asked: i64) {
        let mut seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        seen.insert(mark, asked);
    }
}

impl Answers {
    /// The mark of what mise answers to `query` now, where its `folders` give `given`.
    pub(super) fn mark(
        &self,
        query: &ToolQuery,
        (given, folders): (&Result<String, String>, &str),
        (effective, env): (&[(OsString, OsString)], &BTreeMap<String, String>),
        limit: Duration,
    ) -> Option<String> {
        let tools = self.ask_within(&toolset::tools_of(query), effective, env, limit);
        toolset::mark(&self.keys, query, env, (folders, &tools.ok()?), given)
    }
}
