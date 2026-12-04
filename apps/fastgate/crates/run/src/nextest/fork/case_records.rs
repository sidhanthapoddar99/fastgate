//! Candidate case evidence from one retired Rust test suite.

mod isolation;
#[cfg(any(test, feature = "test-scratch"))]
mod observation;
#[cfg(test)]
mod tests;

use crate::{case::CaseId, contract::RustCaseMode};
use fastgate_observe::{CaseTraceEvidence, QuestionLog};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

#[cfg(test)]
use observation::Observation;
#[cfg(feature = "test-scratch")]
pub(super) use observation::fixture;

/// The isolated decoder projects mutations only after finishing the exact trace.
pub(super) fn runtime_trace(
    evidence: CaseTraceEvidence,
    pid: u32,
    executable: &Path,
) -> Option<CaseTraceEvidence> {
    if let CaseTraceEvidence::Full(log) = &evidence
        && !super::native::runtime::executed(log, pid, executable)
    {
        return None;
    }
    Some(evidence)
}

pub(super) fn enumerable_without_writes(log: &QuestionLog) -> bool {
    let mut budget = MAX_CASE_BYTES;
    isolation::Mutations::from_log(log, &mut budget)
        .is_some_and(|mutations| mutations.no_shared_writes())
}

const MAX_CASE_QUESTIONS: usize = 4096;
const MAX_CASE_BYTES: usize = 256 * 1024;
// Leave room in the outer receipt for the producer and its executable identities.
const MAX_SUITE_BYTES: usize = 16 * 1024 * 1024;
const MAX_SUITE_MUTATION_BYTES: usize = 8 * 1024 * 1024;

/// Evidence observed for a single successful case of a known test executable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaseRecord {
    pub id: CaseId,
    pub executable: PathBuf,
    /// Sorted environment names paired with their fingerprints or provenance markers.
    pub facts: Vec<(String, String)>,
    pub observation: QuestionLog,
}

impl CaseRecord {
    /// An identity for the effective case environment's recorded inputs.
    pub fn environment_fingerprint(&self) -> [u8; 32] {
        super::collector::case_environment::fingerprint(&self.facts)
    }
}

/// Keeps case logs independent of the suite's verdict. Failed and unrecordable
/// cases can still affect a peer, so they take part in isolation checks.
pub(super) struct CaseRecords {
    attempts: BTreeMap<CaseId, Attempt>,
    remaining: usize,
    mutation_bytes: usize,
}

struct Attempt {
    mutations: Option<isolation::Mutations>,
    record: Option<CaseRecord>,
}

impl CaseRecords {
    pub(super) fn new() -> Self {
        Self {
            attempts: BTreeMap::new(),
            remaining: MAX_SUITE_BYTES,
            mutation_bytes: MAX_SUITE_MUTATION_BYTES,
        }
    }

    pub(super) fn observe(
        &mut self,
        id: CaseId,
        executable: &Path,
        facts: Option<Vec<(String, String)>>,
        evidence: Option<CaseTraceEvidence>,
    ) {
        use std::collections::btree_map::Entry;
        match self.attempts.entry(id.clone()) {
            Entry::Occupied(mut entry) => {
                // A second execution cannot attest to the first execution's verdict.
                entry.insert(Attempt {
                    mutations: None,
                    record: None,
                });
            }
            Entry::Vacant(entry) => {
                let (mutations, log) = match evidence {
                    Some(CaseTraceEvidence::Full(log)) => (
                        isolation::Mutations::from_log(&log, &mut self.mutation_bytes),
                        Some(*log),
                    ),
                    Some(CaseTraceEvidence::Mutations(questions)) => (
                        isolation::Mutations::from_questions(&questions, &mut self.mutation_bytes),
                        None,
                    ),
                    None => (None, None),
                };
                let record = facts.zip(log).and_then(|(facts, log)| {
                    new_record(id, executable, facts, log, &mut self.remaining)
                });
                entry.insert(Attempt { mutations, record });
            }
        }
    }

    /// Runtime omissions are checked against exact live revisions on both sides of execution.
    /// Traced producers also require the executed cases to leave every shared name alone.
    pub(super) fn supports_omissions(&self, selected: &[CaseId], mode: RustCaseMode) -> bool {
        !selected.is_empty()
            && self.attempts.len() == selected.len()
            && selected.iter().collect::<BTreeSet<_>>().len() == selected.len()
            && selected.iter().all(|case| {
                self.attempts
                    .get(case)
                    .and_then(|attempt| attempt.mutations.as_ref())
                    .is_some_and(|mutations| {
                        mode == RustCaseMode::RetiredExecutables || mutations.no_shared_writes()
                    })
            })
    }

    #[cfg(test)]
    fn no_shared_writes(&self, selected: &[CaseId]) -> bool {
        self.supports_omissions(selected, RustCaseMode::TracedProducer)
    }

    pub(super) fn finish_by(
        self,
        selected: &[CaseId],
        passed: &BTreeSet<CaseId>,
        started: SystemTime,
        until: Option<Instant>,
    ) -> Vec<CaseRecord> {
        let selected = selected.to_vec();
        let passed = passed.clone();
        let until = fastgate_observe::probe::deadline(until);
        // An unavailable read must never keep the case's verdict waiting on a filesystem.
        fastgate_observe::probe::within(until, move || {
            self.finish_inner(&selected, &passed, started)
        })
        .unwrap_or_default()
    }

    fn finish_inner(
        self,
        selected: &[CaseId],
        passed: &BTreeSet<CaseId>,
        started: SystemTime,
    ) -> Vec<CaseRecord> {
        let selection: BTreeSet<_> = selected.iter().collect();
        if selection.len() != selected.len()
            || passed.iter().any(|id| !selection.contains(id))
            || self.attempts.keys().any(|id| !selection.contains(id))
        {
            return Vec::new();
        }
        let unknown = selected.iter().any(|id| {
            self.attempts
                .get(id)
                .is_none_or(|attempt| attempt.mutations.is_none())
        });
        let mut peers = isolation::Peers::new(unknown, started);
        for (id, attempt) in &self.attempts {
            if let Some(mutations) = &attempt.mutations {
                peers.add(id, mutations);
            }
        }
        self.attempts
            .into_iter()
            .filter_map(|(id, attempt)| {
                let record = attempt.record?;
                let mutations = attempt.mutations?;
                (mutations.no_shared_writes()
                    && passed.contains(&id)
                    && (selected.len() == 1 || peers.independent(&record)))
                .then_some(record)
            })
            .collect()
    }
}

fn new_record(
    id: CaseId,
    executable: &Path,
    mut facts: Vec<(String, String)>,
    log: QuestionLog,
    budget: &mut usize,
) -> Option<CaseRecord> {
    let budget_limit = (*budget).min(MAX_CASE_BYTES);
    if budget_limit == 0
        || !executable.is_absolute()
        || log.questions().len() + log.outputs().len() + log.projected_openings().len()
            > MAX_CASE_QUESTIONS
    {
        return None;
    }
    facts.sort_unstable_by(|(a, _), (b, _)| a.cmp(b));
    if facts.windows(2).any(|pair| pair[0].0 == pair[1].0) {
        return None;
    }
    let record = CaseRecord {
        id,
        executable: executable.to_owned(),
        facts,
        observation: log,
    };
    let mut bound = ByteCount(budget_limit);
    serde_json::to_writer(&mut bound, &record).ok()?;
    *budget -= budget_limit - bound.0;
    Some(record)
}

struct ByteCount(usize);

impl Write for ByteCount {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 = self
            .0
            .checked_sub(bytes.len())
            .ok_or(io::ErrorKind::FileTooLarge)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
