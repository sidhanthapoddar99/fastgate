//! Looking things up in a view: a pass by its strong key, the question trees of a recipe, a
//! question tree by its root and a coverage relation by its digest. Every read is positioned, and a
//! segment or a record that fails its checks can only cause a miss.

use super::batch::MAX_CANDIDATES;
use super::cross_clean::{self, Event, Kind};
use super::records::{self, CANDIDATE, COVERAGE, Candidate, NODE, PASS};
use super::view::{Opened, Segments};
use crate::disk::ids;
use crate::error::{At, damaged};
use crate::{Attempts, Miss, Signer, Store};
use fastgate_segment::{Lookup, Place, Record, SegmentId};
use fastgate_tree::{Coverage, Digest, PassRecord, Shape};
use std::collections::HashSet;

/// What a look-up of a strong key found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Found {
    Pass(Box<Hit>),
    Miss(Miss),
}

/// A pass that no mark refuses, read from one segment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub record: PassRecord,
    /// The segment that holds it and where, so a seal can keep its place.
    pub segment: SegmentId,
    pub place: Place,
}

impl Segments<'_> {
    /// The newest pass stored under `key` that is not expired, then checked against the marks: a
    /// refusal of the key, a quarantine or an unended attempt of its recipe, and a reset.
    pub fn pass(&self, key: &Digest) -> fastgate_diag::Result<Found> {
        self.pass_at(key, ids::now_ms())
    }

    /// [`Segments::pass`] at the time `now_ms`, in milliseconds since the Unix epoch.
    pub fn pass_at(&self, key: &Digest, now_ms: u64) -> fastgate_diag::Result<Found> {
        let (mut damage, mut expired) = (None, false);
        for opened in &self.open {
            for record in self.records(opened, key, PASS, &mut damage)?.iter().rev() {
                match records::read_pass(self.store.signer(), key, &record.bytes) {
                    Err(why) => {
                        damage.get_or_insert(why);
                    }
                    Ok(pass) if self.expired(&pass, now_ms) => expired = true,
                    Ok(pass) => {
                        let store = self.store;
                        let miss =
                            store.blocking_mark(&pass.weak, key, |weak| store.attempts(weak))?;
                        let hit = Hit {
                            record: pass,
                            segment: opened.segment.id(),
                            place: record.place,
                        };
                        return Ok(miss.map_or_else(|| Found::Pass(Box::new(hit)), Found::Miss));
                    }
                }
            }
        }
        Ok(Found::Miss(match (expired, damage) {
            (true, _) => Miss::Expired,
            (false, Some(why)) => Miss::Damaged(why.to_owned()),
            (false, None) => Miss::Absent,
        }))
    }

    /// Counts completed authenticated cross-checkout hedges in this view, up to 100.
    pub fn cross_clean_count(&self, weak: &Digest) -> fastgate_diag::Result<usize> {
        self.clean_count(Kind::CrossCheckout, weak)
    }

    /// Counts completed authenticated landing hedges in this view, up to 100.
    pub fn landing_clean_count(&self, weak: &Digest) -> fastgate_diag::Result<usize> {
        self.clean_count(Kind::Landing, weak)
    }

    fn clean_count(&self, kind: Kind, weak: &Digest) -> fastgate_diag::Result<usize> {
        let store = self.store;
        let generation = store.generation();
        let path = store.live.segments.path();
        if store.live_generation()? != generation || !self.skipped().is_empty() {
            return Err(damaged(path, "the clean hedge history could not be read"));
        }
        let index = Event::index(kind, weak, generation);
        let mut attempts = None;
        let mut clean = HashSet::new();
        for opened in &self.open {
            let mut damage = None;
            let records = self.records(opened, &index, kind.code(), &mut damage)?;
            if let Some(why) = damage {
                return Err(damaged(&store.live.segments.join(&opened.name), why));
            }
            for record in records {
                let Some(event) =
                    Event::read(store.signer(), kind, generation, &index, &record.bytes)
                        .filter(|event| event.weak == *weak)
                else {
                    return Err(damaged(
                        path,
                        "a clean hedge fails authentication or format",
                    ));
                };
                let attempts = match &attempts {
                    Some(attempts) => attempts,
                    None => attempts.insert(store.attempts(weak)?),
                };
                if attempts.completed(&event.attempt) && clean.len() < cross_clean::LIMIT {
                    clean.insert(event.attempt);
                }
            }
        }
        if store.live_generation()? != generation {
            return Err(damaged(
                path,
                "the clean hedge generation changed while reading",
            ));
        }
        Ok(clean.len())
    }

    /// The question trees runs of recipe `weak` asked, newest first, each once, at most 64.
    pub fn candidates(&self, weak: &Digest) -> fastgate_diag::Result<Vec<Digest>> {
        let mut trees: Vec<Candidate> = Vec::new();
        for opened in &self.open {
            if trees.len() == MAX_CANDIDATES
                && trees
                    .last()
                    .is_some_and(|candidate| candidate.rank.newer_than_file(&opened.name))
            {
                break;
            }
            self.extend_candidates(opened, weak, &mut trees)?;
            trees.sort_unstable_by_key(|candidate| std::cmp::Reverse(candidate.rank));
            let mut seen = HashSet::new();
            trees.retain(|candidate| seen.insert(candidate.shape));
            trees.truncate(MAX_CANDIDATES);
        }
        Ok(trees.into_iter().map(|candidate| candidate.shape).collect())
    }

    fn extend_candidates(
        &self,
        opened: &Opened,
        weak: &Digest,
        trees: &mut Vec<Candidate>,
    ) -> fastgate_diag::Result<()> {
        for record in self.records(opened, weak, CANDIDATE, &mut None)? {
            let candidate = Candidate::read(self.store.signer(), &opened.name, &record)
                .map_err(|why| damaged(&self.store.live.segments.join(&opened.name), why))?;
            trees.extend(candidate);
        }
        Ok(())
    }

    /// The question tree whose root digest is `root`, read whole from the newest segment that
    /// holds all of it. A tree no segment holds whole is none.
    pub fn shape(&self, root: &Digest) -> Option<Shape> {
        let signer = self.store.signer();
        self.open.iter().find_map(|opened| {
            let fetch = |digest: &Digest| node(opened, digest, signer);
            Shape::decode(root, fetch).ok()
        })
    }

    /// The coverage relation named `digest`.
    pub fn coverage(&self, digest: &Digest) -> fastgate_diag::Result<Option<Coverage>> {
        for opened in &self.open {
            for record in self.records(opened, digest, COVERAGE, &mut None)? {
                if let Some(coverage) =
                    records::read_coverage(self.store.signer(), digest, &record.bytes)
                {
                    return Ok(Some(coverage));
                }
            }
        }
        Ok(None)
    }

    /// The records of `kind` stored under `key` in one segment, in the order they were written. A
    /// damaged page or block reads as no record, and its reason is kept in `damage`.
    fn records(
        &self,
        opened: &Opened,
        key: &Digest,
        kind: u32,
        damage: &mut Option<&'static str>,
    ) -> fastgate_diag::Result<Vec<Record>> {
        let path = self.store.live.segments.join(&opened.name);
        match opened.segment.find(key.as_bytes()) {
            Ok(Lookup::Found(found)) => Ok(found.into_iter().filter(|r| r.kind == kind).collect()),
            Ok(Lookup::Absent) => Ok(Vec::new()),
            Ok(Lookup::Damaged(why)) => {
                damage.get_or_insert(why);
                Ok(Vec::new())
            }
            Err(fastgate_segment::Error::Io(e))
                if e.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                damage.get_or_insert("a segment ended inside a record or index page");
                Ok(Vec::new())
            }
            Err(e) => Err(super::io_error(e)).at(&path, "read"),
        }
    }

    fn expired(&self, pass: &PassRecord, now_ms: u64) -> bool {
        pass.finished_ms.saturating_add(self.store.keep_ms()) < now_ms
    }
}

impl Store {
    /// Determines whether a mark refuses a found pass.
    fn blocking_mark(
        &self,
        weak: &Digest,
        key: &Digest,
        attempts: impl FnOnce(&Digest) -> fastgate_diag::Result<Attempts>,
    ) -> fastgate_diag::Result<Option<Miss>> {
        // A failing attempt writes its refusal or quarantine before its end. Check the marks
        // after reading the attempts so an attempt that just ended cannot hide its failure.
        let unresolved = !attempts(weak)?.is_resolved();
        let miss = if self.is_refused(key)? {
            Some(Miss::Refused)
        } else if self.is_quarantined(weak)? {
            Some(Miss::Quarantined)
        } else if unresolved {
            Some(Miss::Unresolved)
        } else if self.live_generation()? != self.generation() {
            Some(Miss::Reset)
        } else {
            None
        };
        Ok(miss)
    }
}

/// A question-tree node stored in one segment, by its digest. The tree's decoder checks that the
/// bytes hash to the digest.
fn node(opened: &Opened, digest: &Digest, signer: &dyn Signer) -> Option<Vec<u8>> {
    match opened.segment.find(digest.as_bytes()) {
        Ok(Lookup::Found(found)) => found
            .iter()
            .filter(|r| r.kind == NODE)
            .find_map(|r| records::verified(signer, NODE, digest, &r.bytes).map(<[u8]>::to_vec)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Domain, Signer};
    use std::path::PathBuf;
    use std::sync::Arc;

    struct TestSigner;

    impl Signer for TestSigner {
        fn sign(&self, _: Domain, digest: &[u8; 32]) -> [u8; 32] {
            *digest
        }
    }

    #[test]
    fn a_refusal_written_as_a_pending_attempt_ends_blocks_the_pass() {
        let runtime =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/fixture-runtime");
        std::fs::create_dir_all(&runtime).expect("slot scratch");
        let place = tempfile::tempdir_in(runtime).expect("fixture scratch");
        let store = Store::open_at(place.path(), Arc::new(TestSigner)).expect("store");
        let weak = Digest::of(b"recipe");
        let key = Digest::of(b"pass");
        let pending = store.begin(&weak).expect("begin failed attempt");

        let blocker = store.blocking_mark(&weak, &key, |weak| {
            store.refuse(&key)?;
            pending.end()?;
            store.attempts(weak)
        });
        assert_eq!(blocker.expect("marks"), Some(Miss::Refused));
    }
}
