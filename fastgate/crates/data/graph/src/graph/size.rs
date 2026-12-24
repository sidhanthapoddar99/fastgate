//! How large a graph may grow. Nothing in it is removed by itself, so one that holds far more than
//! its newest results is begun anew.

use crate::format::table::{Keyed, Thing};
use crate::graph::files::{Member, members};
use crate::model::*;
use crate::pack::Pack;
use crate::{Answer, Graph};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// So many times the room of the newest result of each of its works a graph may take. The results
/// of older files are only worth something when somebody goes back to them, and seldom so far.
const TIMES: u64 = 100;
/// A log that is longer than this costs more at every start than a fold now and then.
const LONG: u64 = 1 << 20;

/// The newest result of the works of one name.
struct Newest {
    seq: Seq,
    bytes: u64,
    sets: Vec<NameSet>,
    details: Vec<Detail>,
}

impl Graph {
    /// Whether the log has grown so long that reading it at every start costs more than a fold now
    /// and then.
    pub fn wants_fold(&self) -> bool {
        self.log.len() > LONG
    }

    /// As [`Graph::wants_fold`], for the graph in `folder`, which is not opened for it. The room that
    /// a log keeps free for a full disk counts too.
    pub fn is_long(folder: &Path) -> bool {
        let mut members = members(folder).unwrap_or_default().into_iter();
        let newest = members.rfind(|(member, _)| matches!(member, Member::Log(_)));
        let len = |path: &Path| path.metadata().map_or(0, |meta| meta.len());
        newest.is_some_and(|(_, path)| len(&path) > LONG)
    }

    /// The bytes that the graph in `folder` takes, which is not opened for it. What cannot be read
    /// counts as nothing.
    pub fn size(folder: &Path) -> u64 {
        let members = members(folder).unwrap_or_default().into_iter();
        let lens = members.filter_map(|(_, path)| Some(path.metadata().ok()?.len()));
        lens.sum()
    }

    /// Whether the graph takes far more room than the newest result of each work that it knows.
    /// It reads much, so ask only when nobody waits.
    pub fn has_outgrown(&mut self) -> Answer<bool> {
        self.refresh()?;
        let packs: u64 = self.packs.iter().map(Pack::len).sum();
        Ok(packs + self.log.len() > TIMES.saturating_mul(self.newest_results()?))
    }

    /// The bytes that the newest result of each name takes, with all that it points at.
    fn newest_results(&self) -> Answer<u64> {
        let mut works: BTreeSet<u128> = self.news.works.keys().copied().collect();
        for pack in &self.packs {
            pack.each_keyed(Keyed::Work, 0..=u128::MAX, |key, _| {
                works.insert(key);
            })?;
        }
        let mut newest: BTreeMap<Name, Newest> = BTreeMap::new();
        for work in works {
            let Some(stored) = self.stored(Print::from_key(work))? else {
                continue;
            };
            let Some(last) = stored.outcomes.iter().max_by_key(|proof| proof.seq) else {
                continue;
            };
            let name = stored.owner.name;
            if newest.get(&name).is_none_or(|known| known.seq < last.seq) {
                newest.insert(name, Newest::of(last));
            }
        }
        let mut sets: BTreeSet<NameSet> = BTreeSet::new();
        let mut details: BTreeSet<Detail> = BTreeSet::new();
        let mut names: BTreeSet<Name> = newest.keys().copied().collect();
        let mut bytes: u64 = newest.values().map(|one| one.bytes).sum();
        for one in newest.into_values() {
            sets.extend(one.sets);
            details.extend(one.details);
        }
        for set in sets {
            bytes += self.thing(Thing::Set, set.0)?.len() as u64;
            names.extend(self.entries_of(set)?.into_iter().map(|entry| entry.name));
        }
        for detail in details {
            bytes += self.thing(Thing::Detail, detail.0)?.len() as u64;
        }
        for name in names {
            bytes += self.thing(Thing::Name, name.0)?.len() as u64;
        }
        Ok(bytes)
    }
}

impl Newest {
    fn of(proof: &Proof) -> Self {
        let outcome = &proof.outcome;
        let mut value = Vec::new();
        crate::format::coding::put_outcome(&mut value, outcome, proof.started, proof.seq);
        Self {
            seq: proof.seq,
            bytes: value.len() as u64,
            sets: [Some(outcome.reads), outcome.found.map(|found| found.names)]
                .into_iter()
                .flatten()
                .collect(),
            details: outcome.details.iter().map(|(_, detail)| *detail).collect(),
        }
    }
}
