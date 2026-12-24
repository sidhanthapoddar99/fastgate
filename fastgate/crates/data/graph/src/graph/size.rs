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
/// So many times the room of what the files of each worktree are, for the tables around them and for
/// the differences that led there.
const TIMES_FILES: u64 = 4;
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

    /// Whether the graph takes far more room than the newest result of each work that it knows and
    /// what the files of each worktree are.
    /// It reads much, so ask only when nobody waits. Once `stop` says so it breaks off, and then the
    /// graph has not outgrown them, as far as anybody knows.
    pub fn has_outgrown(&mut self, stop: &dyn Fn() -> bool) -> Answer<bool> {
        self.refresh()?;
        let packs: u64 = self.packs.iter().map(Pack::len).sum();
        let size = packs + self.log.len();
        let Some(newest) = self.newest_results(stop)? else {
            return Ok(false);
        };
        let may_take = TIMES.saturating_mul(newest);
        if size <= may_take {
            return Ok(false);
        }
        let files = self.files_of_worktrees(stop)?;
        Ok(files.is_some_and(|bytes| size - may_take > TIMES_FILES.saturating_mul(bytes)))
    }

    /// The bytes that the files of all worktrees take, each with its name and content. `None` when
    /// `stop` came before they were counted.
    fn files_of_worktrees(&self, stop: &dyn Fn() -> bool) -> Answer<Option<u64>> {
        let mut names = BTreeSet::new();
        let mut bytes = 0;
        for worktree in self.all_worktrees()? {
            if stop() {
                return Ok(None);
            }
            let files = self.contents_of(worktree.snapshot)?;
            bytes += (files.len() * size_of::<(u32, Print)>()) as u64;
            names.extend(files.into_iter().map(|(name, _)| (Thing::Name, name.0)));
        }
        Ok(self.room_of(names, stop)?.map(|room| bytes + room))
    }

    /// The bytes of `things`, unless `stop` came before they were counted.
    fn room_of(
        &self,
        things: BTreeSet<(Thing, u32)>,
        stop: &dyn Fn() -> bool,
    ) -> Answer<Option<u64>> {
        let mut bytes = 0;
        for (thing, number) in things {
            if stop() {
                return Ok(None);
            }
            bytes += self.thing(thing, number)?.len() as u64;
        }
        Ok(Some(bytes))
    }

    /// The bytes that the newest result of each name takes, with all that it points at. `None` when
    /// `stop` came before they were counted.
    fn newest_results(&self, stop: &dyn Fn() -> bool) -> Answer<Option<u64>> {
        let Some(newest) = self.newest_of_each(stop)? else {
            return Ok(None);
        };
        let mut sets: BTreeSet<NameSet> = BTreeSet::new();
        let mut things: BTreeSet<(Thing, u32)> = BTreeSet::new();
        let bytes: u64 = newest.values().map(|one| one.bytes).sum();
        things.extend(newest.keys().map(|name| (Thing::Name, name.0)));
        for one in newest.into_values() {
            sets.extend(one.sets);
            let details = one.details.into_iter();
            things.extend(details.map(|detail| (Thing::Detail, detail.0)));
        }
        for set in sets {
            if stop() {
                return Ok(None);
            }
            things.insert((Thing::Set, set.0));
            let entries = self.entries_of(set)?.into_iter();
            things.extend(entries.map(|entry| (Thing::Name, entry.name.0)));
        }
        Ok(self.room_of(things, stop)?.map(|room| bytes + room))
    }

    /// The newest result of each name. `None` when `stop` came before all works were read.
    fn newest_of_each(&self, stop: &dyn Fn() -> bool) -> Answer<Option<BTreeMap<Name, Newest>>> {
        let mut works: BTreeSet<u128> = self.news.works.keys().copied().collect();
        for pack in &self.packs {
            pack.each_keyed(Keyed::Work, 0..=u128::MAX, |key, _| {
                works.insert(key);
            })?;
        }
        let mut newest: BTreeMap<Name, Newest> = BTreeMap::new();
        for work in works {
            if stop() {
                return Ok(None);
            }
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
        Ok(Some(newest))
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
