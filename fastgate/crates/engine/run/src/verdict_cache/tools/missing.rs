//! The tools that did not answer a question for a key. On a new machine a version manager installs a
//! tool when somebody starts it, and a question that only asks must not make it do so. Then no key
//! names the tool, no pass is stored, and the next run runs everything again. So before its first
//! command, a run starts such a tool once, as its targets would a moment later, and looks at
//! everything anew. Whatever it tests, it tests with the tool that the key names. A question that
//! still has no answer is told with what its tool said.

use super::{Answers, Failed, NO_ANSWER, run_with, shared, toolset};
use crate::language::{ToolQuery, ToolStart};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::sync::atomic::AtomicBool;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

/// How long a tool may take to install itself. A toolchain is a few hundred megabytes.
const LIMIT: Duration = Duration::from_secs(10 * 60);

type Question = (ToolQuery, BTreeMap<String, String>);

#[derive(Default)]
pub(super) struct Unanswered {
    /// The questions to ask once more, by their digest.
    open: Mutex<BTreeMap<String, Question>>,
    /// The digests of those that were asked once more, here or in the coordinator of this run.
    started: BTreeSet<String>,
    /// What each tool said instead of an answer, by the reason that names the question.
    said: Mutex<BTreeMap<String, String>>,
}

impl Unanswered {
    /// Takes over the digests of the questions that the coordinator asked once more.
    pub(super) fn started_before(&mut self, digests: &mut Vec<String>) {
        self.started.extend(digests.drain(..));
    }

    /// The digests of the questions that were asked once more.
    pub(super) fn started(&self) -> Vec<String> {
        self.started.iter().cloned().collect()
    }

    /// Keeps what the tool of `query` said, and gives the reason that stands for its answer.
    pub(super) fn told(&self, failed: Failed) -> String {
        let mut said = self.said.lock().unwrap_or_else(PoisonError::into_inner);
        said.insert(failed.why.clone(), failed.said);
        failed.why
    }
}

/// The first words in a tool's stderr: a version manager names the fault there, and how to repair it.
pub(super) fn first_words(mut stderr: &File) -> String {
    const LINES: usize = 3;
    const MOST: usize = 300;
    let mut bytes = Vec::new();
    let read = stderr.seek(SeekFrom::Start(0));
    if read
        .and_then(|_| stderr.take(4096).read_to_end(&mut bytes))
        .is_err()
    {
        return String::new();
    }
    let text = String::from_utf8_lossy(&bytes);
    let lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let words = lines.take(LINES).collect::<Vec<_>>().join(" ");
    words
        .chars()
        .filter(|ch| !ch.is_control())
        .take(MOST)
        .collect()
}

impl Answers {
    /// Notes a question in the environment `env`, named by its part `effective`, that its tool did
    /// not answer, when the target's own start of the tool, `start`, can install it.
    pub(in crate::verdict_cache) fn note_unanswered(
        &self,
        query: &ToolQuery,
        (effective, env): (&[(OsString, OsString)], &BTreeMap<String, String>),
        start: &ToolStart,
        answer: &Result<String, String>,
    ) {
        if start.installs && answer.as_ref().is_err_and(|why| why.ends_with(NO_ANSWER)) {
            let mut open = (self.unanswered.open.lock()).unwrap_or_else(PoisonError::into_inner);
            let digest = shared::key_digest(&self.keys, query, effective);
            open.insert(digest, (query.clone(), env.clone()));
        }
    }

    /// What the tool said whose question has no answer for the reason `why`.
    pub(in crate::verdict_cache) fn said_instead(&self, why: &str) -> Option<String> {
        let said = self.unanswered.said.lock();
        let said = said.unwrap_or_else(PoisonError::into_inner);
        said.get(why).cloned()
    }

    /// Asks what no tool answered once more, as the targets of a run start their tools, so a version
    /// manager installs what is missing. Says whether a tool answered now. Then every question is
    /// open again.
    pub(in crate::verdict_cache) fn install_missing(&mut self) -> bool {
        let open = self.unanswered.open.get_mut();
        let open = std::mem::take(open.unwrap_or_else(PoisonError::into_inner));
        let mut answered = false;
        // One after the other, because two would install the same tool.
        for (digest, (query, env)) in open {
            if !self.unanswered.started.insert(digest) {
                continue;
            }
            let _timer = fastgate_base::trace::span("cache_install_tool");
            answered |= run_with(&query, &env, &[], LIMIT).is_ok();
        }
        if answered {
            let records = self.recorded.is_some();
            toolset::forget();
            self.reset();
            // What a version manager said before it installed the tool is not so any more.
            self.manager_checks = Mutex::default();
            self.unshareable_probe = AtomicBool::new(false);
            if records {
                self.record_shared();
            }
        }
        answered
    }
}

#[cfg(all(test, unix))]
mod tests;
