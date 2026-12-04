//! The checked, self-contained graph of the passes retained by one merge.

use super::{Maintenance, millis};
use crate::Store;
use crate::segments::cross_clean::{self, CROSS_CLEAN, Event, Kind, LANDING_CLEAN};
use crate::segments::records::{self, CANDIDATE, COVERAGE, Candidate, NODE, PASS, Rank};
use crate::sweep::Names;
use fastgate_segment::{Record, Segment};
use fastgate_tree::{Coverage, Digest, PassRecord, Shape};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::File;
use std::io;
use std::time::Duration;

const UNNAMED_MS: u64 = Duration::from_secs(30 * 24 * 60 * 60).as_millis() as u64;

pub(super) struct Pass {
    pub(super) record: PassRecord,
    pub(super) raw: Record,
}

struct StoredCandidate {
    weak: Digest,
    shape: Digest,
    rank: Rank,
    raw: Record,
}

#[derive(Default)]
pub(super) struct Graph {
    pub(super) passes: BTreeMap<Digest, Pass>,
    nodes: BTreeMap<Digest, Record>,
    coverages: BTreeMap<Digest, Record>,
    candidates: Vec<StoredCandidate>,
    clean: BTreeMap<(Digest, Kind), BTreeMap<String, Record>>,
}

impl Graph {
    pub(super) fn scan(
        &mut self,
        store: &Store,
        segment: &Segment<File>,
        name: &str,
        mode: Maintenance,
        now_ms: u64,
    ) -> io::Result<()> {
        segment
            .try_scan(|record| {
                mode.checkpoint()?;
                self.record(store, name, record, now_ms)?;
                Ok(())
            })
            .map_err(crate::segments::io_error)
    }

    pub(super) fn sort_candidates(&mut self) {
        self.candidates
            .sort_unstable_by_key(|candidate| std::cmp::Reverse(candidate.rank));
    }

    fn record(&mut self, store: &Store, name: &str, record: Record, now_ms: u64) -> io::Result<()> {
        let signer = store.signer();
        let key = Digest(record.key);
        match record.kind {
            NODE if records::verified(signer, NODE, &key, &record.bytes)
                .is_some_and(|bytes| Digest::of(bytes) == key) =>
            {
                self.nodes.insert(key, record);
            }
            COVERAGE if records::read_coverage(signer, &key, &record.bytes).is_some() => {
                self.coverages.insert(key, record);
            }
            CANDIDATE => self.record_candidate(store, name, record)?,
            CROSS_CLEAN => self.record_clean(store, Kind::CrossCheckout, &key, record),
            LANDING_CLEAN => self.record_clean(store, Kind::Landing, &key, record),
            PASS => {
                if let Ok(pass) = records::read_pass(signer, &key, &record.bytes)
                    && pass.finished_ms.saturating_add(store.keep_ms()) >= now_ms
                {
                    self.passes.insert(
                        key,
                        Pass {
                            record: pass,
                            raw: record,
                        },
                    );
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn record_clean(&mut self, store: &Store, kind: Kind, index: &Digest, raw: Record) {
        let Some(event) = Event::read(store.signer(), kind, store.generation(), index, &raw.bytes)
        else {
            return;
        };
        let samples = self.clean.entry((event.weak, kind)).or_default();
        if samples.len() < cross_clean::LIMIT {
            samples.entry(event.attempt).or_insert(raw);
        }
    }

    fn record_candidate(&mut self, store: &Store, name: &str, mut raw: Record) -> io::Result<()> {
        let signer = store.signer();
        if let Some(candidate) = Candidate::read(signer, name, &raw)
            .map_err(|why| io::Error::new(io::ErrorKind::InvalidData, why))?
        {
            let weak = Digest(raw.key);
            raw.bytes = candidate.encode(signer, &weak);
            self.candidates.push(StoredCandidate {
                weak,
                shape: candidate.shape,
                rank: candidate.rank,
                raw,
            });
        }
        Ok(())
    }

    pub(super) fn ranked<'a>(
        &'a self,
        store: &Store,
        seals: &Names,
        now_ms: u64,
        mode: Maintenance,
    ) -> io::Result<Vec<&'a Pass>> {
        let mut keep = Vec::new();
        for pass in self.passes.values() {
            mode.checkpoint()?;
            let record = &pass.record;
            let named = seals.get(&record.key).copied().map(millis);
            if (matches!(mode, Maintenance::SegmentPressure(_))
                || survives(record, named, now_ms, store.keep_ms()))
                && !store.is_refused(&record.key).map_err(io::Error::other)?
            {
                keep.push((named, record.finished_ms, pass));
            }
        }
        keep.sort_unstable_by_key(|(named, finish, pass)| (*named, *finish, pass.record.key));
        Ok(keep.into_iter().map(|(_, _, pass)| pass).collect())
    }

    pub(super) fn entries<'a>(
        &'a self,
        store: &Store,
        passes: &[&'a Pass],
        keep_history: bool,
        mode: Maintenance,
    ) -> io::Result<Vec<&'a Record>> {
        let mut keep = Kept::default();
        let mut paths = HashMap::new();
        for pass in passes {
            mode.checkpoint()?;
            self.keep_pass(&mut keep, &mut paths, store, pass, mode)?;
        }
        self.keep_candidates(&mut keep, &mut paths, store, keep_history, mode)?;
        for recipe in keep.recipes {
            mode.checkpoint()?;
            for kind in Kind::ALL {
                if let Some(samples) = self.clean.get(&(recipe, kind)) {
                    keep.entries.extend(samples.values());
                }
            }
        }
        Ok(keep.entries)
    }

    fn keep_pass<'a>(
        &'a self,
        keep: &mut Kept<'a>,
        paths: &mut HashMap<Digest, Option<Reachable>>,
        store: &Store,
        pass: &'a Pass,
        mode: Maintenance,
    ) -> io::Result<()> {
        let pass_key = &pass.record;
        let Some(tree) = self.reachable(paths, store, pass_key.shape, mode)? else {
            return Ok(());
        };
        let Some(coverage) = self.coverages.get(&pass_key.coverage) else {
            return Ok(());
        };
        let checked = records::verified(
            store.signer(),
            COVERAGE,
            &pass_key.coverage,
            &coverage.bytes,
        )
        .and_then(|bytes| Coverage::decode(bytes).ok())
        .is_some_and(|coverage| coverage.check(&tree.shape).is_ok());
        if checked {
            self.keep_nodes(keep, tree);
            keep.once(coverage);
            keep.entries.push(&pass.raw);
            keep.witnesses.insert((pass_key.weak, pass_key.shape));
            keep.recipes.insert(pass_key.weak);
        }
        Ok(())
    }

    fn keep_candidates<'a>(
        &'a self,
        keep: &mut Kept<'a>,
        paths: &mut HashMap<Digest, Option<Reachable>>,
        store: &Store,
        keep_history: bool,
        mode: Maintenance,
    ) -> io::Result<()> {
        let mut seen = HashMap::<Digest, HashSet<Digest>>::new();
        let mut ordered = Vec::new();
        for candidate in &self.candidates {
            mode.checkpoint()?;
            if !keep_history && !keep.witnesses.contains(&(candidate.weak, candidate.shape)) {
                continue;
            }
            let roots = seen.entry(candidate.weak).or_default();
            if roots.len() >= crate::MAX_CANDIDATES || !roots.insert(candidate.shape) {
                continue;
            }
            if let Some(tree) = self.reachable(paths, store, candidate.shape, mode)? {
                self.keep_nodes(keep, tree);
                ordered.push(&candidate.raw);
            }
        }
        keep.entries.extend(ordered.into_iter().rev());
        Ok(())
    }

    fn reachable<'a>(
        &self,
        paths: &'a mut HashMap<Digest, Option<Reachable>>,
        store: &Store,
        root: Digest,
        mode: Maintenance,
    ) -> io::Result<Option<&'a Reachable>> {
        let retained = paths.entry(root).or_insert_with(|| {
            let mut nodes = Vec::new();
            let shape = Shape::decode(&root, |digest| {
                mode.checkpoint().ok()?;
                let node = self.nodes.get(digest)?;
                let data = records::verified(store.signer(), NODE, digest, &node.bytes)?;
                nodes.push(*digest);
                Some(data.to_vec())
            })
            .ok()?;
            Some(Reachable { shape, nodes })
        });
        mode.checkpoint()?;
        Ok(retained.as_ref())
    }

    fn keep_nodes<'a>(&'a self, keep: &mut Kept<'a>, tree: &Reachable) {
        for digest in &tree.nodes {
            if let Some(node) = self.nodes.get(digest) {
                keep.once(node);
            }
        }
    }
}

struct Reachable {
    shape: Shape,
    nodes: Vec<Digest>,
}

#[derive(Default)]
struct Kept<'a> {
    entries: Vec<&'a Record>,
    named: HashSet<(u32, [u8; 32])>,
    witnesses: HashSet<(Digest, Digest)>,
    recipes: BTreeSet<Digest>,
}

impl<'a> Kept<'a> {
    fn once(&mut self, entry: &'a Record) {
        if self.named.insert((entry.kind, entry.key)) {
            self.entries.push(entry);
        }
    }
}

fn survives(record: &PassRecord, seal_ms: Option<u64>, now_ms: u64, keep_ms: u64) -> bool {
    record.finished_ms.saturating_add(keep_ms) >= now_ms
        && (seal_ms.is_some() || record.finished_ms.saturating_add(UNNAMED_MS) >= now_ms)
}
