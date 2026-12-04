//! What one writer publishes in one segment. A pass brings the question tree and the coverage it
//! names, so every segment is self-contained: nothing in it refers to another file, no reference
//! can dangle, and a merge can never take a node from under a concurrent publisher.

use super::cross_clean::{self, Event, Kind};
use super::records::{self, CANDIDATE, COVERAGE, NODE, PASS};
use crate::Attempt;
use crate::error::not_stored;
use crate::key::{Signer, strong_key};
use fastgate_tree::{Coverage, Digest, PassRecord, Shape};
use std::collections::{BTreeMap, HashSet};

/// The most question trees one recipe keeps, newest first.
pub const MAX_CANDIDATES: usize = 64;

/// The records of one publication, in the order they are written: question trees, parent before
/// child, then coverage relations, candidates and passes.
#[derive(Default)]
pub struct Batch {
    named: HashSet<Digest>,
    nodes: Vec<(Digest, Vec<u8>)>,
    coverage: Vec<(Digest, Vec<u8>)>,
    candidates: BTreeMap<Digest, Vec<Digest>>,
    passes: Vec<PassRecord>,
    clean: Vec<Event>,
}

/// One record as the segment writer takes it.
pub(crate) struct Entry {
    pub(crate) kind: u32,
    pub(crate) key: Digest,
    pub(crate) bytes: Vec<u8>,
}

impl Batch {
    pub fn new() -> Batch {
        Batch::default()
    }

    /// Records that a run of recipe `weak` asked `shape`, with no pass: the next run of the recipe
    /// tries this question tree.
    pub fn shape(&mut self, weak: &Digest, shape: &Shape) -> fastgate_diag::Result<()> {
        let trees = self.candidates.entry(*weak).or_default();
        if !trees.contains(&shape.digest()) {
            if trees.len() == MAX_CANDIDATES {
                return Err(not_stored(format!(
                    "one recipe asked more than {MAX_CANDIDATES} question trees"
                )));
            }
            trees.push(shape.digest());
        }
        for (digest, bytes) in shape.encode() {
            if self.named.insert(digest) {
                self.nodes.push((digest, bytes));
            }
        }
        Ok(())
    }

    /// Adds a pass with the question tree and the coverage it names. The record must name both, and
    /// every label the coverage holds must be one the run read. A second pass under one key adds
    /// nothing, because its key already names the same recipe and answers.
    pub fn pass(
        &mut self,
        record: PassRecord,
        shape: &Shape,
        coverage: &Coverage,
    ) -> fastgate_diag::Result<()> {
        if record.shape != shape.digest() {
            return Err(not_stored("the record names another question tree"));
        }
        if record.coverage != coverage.digest() {
            return Err(not_stored("the record names another coverage relation"));
        }
        coverage.check(shape).map_err(not_stored)?;
        record.encode().map_err(not_stored)?;
        self.shape(&record.weak, shape)?;
        if self.named.insert(record.coverage) {
            self.coverage.push((record.coverage, coverage.encode()));
        }
        if !self.passes.iter().any(|held| held.key == record.key) {
            self.passes.push(record);
        }
        Ok(())
    }

    /// Stages a clean hedge with the matching pass already in this publication.
    pub fn cross_clean(
        &mut self,
        attempt: &Attempt<'_>,
        key: &Digest,
    ) -> fastgate_diag::Result<()> {
        self.clean(Kind::CrossCheckout, attempt, key)
    }

    /// Stages a clean landing hedge with its matching pass and exact pending attempt.
    pub fn landing_clean(
        &mut self,
        attempt: &Attempt<'_>,
        key: &Digest,
    ) -> fastgate_diag::Result<()> {
        self.clean(Kind::Landing, attempt, key)
    }

    fn clean(
        &mut self,
        kind: Kind,
        attempt: &Attempt<'_>,
        key: &Digest,
    ) -> fastgate_diag::Result<()> {
        let weak = *attempt.weak();
        if !self
            .passes
            .iter()
            .any(|pass| pass.weak == weak && pass.key == *key)
        {
            return Err(not_stored("a clean hedge needs its matching pass"));
        }
        let mut events = self
            .clean
            .iter()
            .filter(|event| event.weak == weak && event.kind == kind);
        if events.clone().count() < cross_clean::LIMIT
            && !events.any(|event| event.attempt == attempt.id())
        {
            self.clean.push(Event {
                kind,
                weak,
                pass: *key,
                attempt: attempt.id().to_owned(),
            });
        }
        Ok(())
    }

    pub(super) fn clean_events(&self) -> &[Event] {
        &self.clean
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty() && self.passes.is_empty()
    }

    /// The passes the batch holds.
    pub fn passes(&self) -> &[PassRecord] {
        &self.passes
    }

    /// Every record in writing order, signing those that carry a code. Every pass's key must be
    /// the home key's code of its recipe and answers, or nothing is written.
    pub(crate) fn entries(
        &self,
        signer: &dyn Signer,
        generation: u64,
    ) -> fastgate_diag::Result<Vec<Entry>> {
        for pass in &self.passes {
            if strong_key(signer, &pass.pass_digest()) != pass.key {
                return Err(not_stored(
                    "its key is not this home's key of its recipe and answers",
                ));
            }
        }
        let mut entries = Vec::new();
        let named = |kind, (key, bytes): &(Digest, Vec<u8>)| Entry {
            kind,
            key: *key,
            bytes: records::signed(signer, kind, key, bytes),
        };
        entries.extend(self.nodes.iter().map(|node| named(NODE, node)));
        entries.extend(
            self.coverage
                .iter()
                .map(|relation| named(COVERAGE, relation)),
        );
        for (weak, trees) in &self.candidates {
            for tree in trees {
                let bytes = records::signed(signer, CANDIDATE, weak, tree.as_bytes());
                entries.push(Entry {
                    kind: CANDIDATE,
                    key: *weak,
                    bytes,
                });
            }
        }
        for pass in &self.passes {
            let payload = pass.encode().map_err(not_stored)?;
            let bytes = records::signed(signer, PASS, &pass.key, &payload);
            entries.push(Entry {
                kind: PASS,
                key: pass.key,
                bytes,
            });
        }
        entries.extend(
            self.clean
                .iter()
                .map(|event| event.encode(signer, generation)),
        );
        Ok(entries)
    }
}
