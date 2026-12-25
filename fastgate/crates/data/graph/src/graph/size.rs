//! How large a graph may grow. Nothing in it is removed by itself, so one that holds far more than
//! its newest results is begun anew.

use crate::format::coding::put_outcome;
use crate::format::table::{Keyed, Thing};
use crate::graph::files::{Member, members};
use crate::model::*;
use crate::pack::Pack;
use crate::{Answer, Graph};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// So many times the room of the newest result of each of its works a graph may take. The results
/// of older files are only worth something when somebody goes back to them, and seldom so far.
const TIMES: u64 = 100;
/// So many times the room of what the files of each worktree are, for the tables around them and for
/// the differences that led there.
const TIMES_FILES: u64 = 4;
/// So many worktrees count as in use: those whose files changed last. Nobody says when one is gone,
/// and a graph sees a new one for each task of an agent.
const IN_USE: usize = 100;
/// A log that is longer than this costs more at every start than a fold now and then.
const LONG: u64 = 1 << 20;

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

    /// Whether the graph takes far more room than the newest result of each target and check and what
    /// the files of the worktrees are, as far as those are in use.
    ///
    /// It reads as much as those take, however much history there is. So a look comes to its end,
    /// and it need not be broken off: one that is, says nothing, and the next one is no shorter.
    pub fn has_outgrown(&mut self) -> Answer<bool> {
        self.refresh()?;
        let packs: u64 = self.packs.iter().map(Pack::len).sum();
        let size = packs + self.log.len();
        let worktrees = self.worktrees_in_use()?;
        let may_take = TIMES.saturating_mul(self.newest_results(&worktrees)?);
        if size <= may_take {
            return Ok(false);
        }
        let files = self.files_of(&worktrees)?;
        Ok(size - may_take > TIMES_FILES.saturating_mul(files))
    }

    /// The worktrees that count as in use, the one whose files changed last first.
    pub(super) fn worktrees_in_use(&self) -> Answer<Vec<Worktree>> {
        let mut worktrees = self.all_worktrees()?;
        // A list gets a higher number than every one before it.
        worktrees.sort_unstable_by_key(|worktree| Reverse(worktree.snapshot.0));
        worktrees.truncate(IN_USE);
        Ok(worktrees)
    }

    /// For each name that `worktrees` used, the work that the first of them used last, and the place
    /// of that one among them.
    pub(super) fn newest_works(worktrees: &[Worktree]) -> BTreeMap<Name, (Print, usize)> {
        let mut works = BTreeMap::new();
        for (at, worktree) in worktrees.iter().enumerate() {
            for (name, work) in &worktree.used {
                works.entry(*name).or_insert((*work, at));
            }
        }
        works
    }

    /// The bytes that the files of `worktrees` take, each with its name and content.
    fn files_of(&self, worktrees: &[Worktree]) -> Answer<u64> {
        let mut names = BTreeSet::new();
        let mut bytes = 0;
        for worktree in worktrees {
            let files = self.contents_of(worktree.snapshot)?;
            bytes += (files.len() * size_of::<(u32, Print)>()) as u64;
            names.extend(files.into_iter().map(|(name, _)| (Thing::Name, name.0)));
        }
        Ok(bytes + self.room_of(names)?)
    }

    fn room_of(&self, things: BTreeSet<(Thing, u32)>) -> Answer<u64> {
        let mut bytes = 0;
        for (thing, number) in things {
            bytes += self.thing(thing, number)?.len() as u64;
        }
        Ok(bytes)
    }

    /// The bytes of one result for each name that `worktrees` used, with all that it points at: the
    /// newest one of the work that the first of them used last.
    fn newest_results(&self, worktrees: &[Worktree]) -> Answer<u64> {
        let works = Self::newest_works(worktrees);
        self.load(Keyed::Work, works.values().map(|(work, _)| work.key()))?;
        let (mut bytes, mut value) = (0, Vec::new());
        let mut sets: BTreeSet<NameSet> = BTreeSet::new();
        let mut things: BTreeSet<(Thing, u32)> = BTreeSet::new();
        for (name, (work, _)) in works {
            // A worktree notes other things in the same way, which are no works.
            let stored = self.stored(work)?;
            let outcomes = stored.iter().flat_map(|stored| &stored.outcomes);
            let Some(last) = outcomes.max_by_key(|proof| proof.seq) else {
                continue;
            };
            let outcome = &last.outcome;
            value.clear();
            put_outcome(&mut value, outcome, last.started, last.seq);
            bytes += value.len() as u64;
            things.insert((Thing::Name, name.0));
            sets.insert(outcome.reads);
            sets.extend(outcome.found.map(|found| found.names));
            let details = outcome.details.iter();
            things.extend(details.map(|(_, detail)| (Thing::Detail, detail.0)));
        }
        for set in sets {
            things.insert((Thing::Set, set.0));
            let entries = self.entries_of(set)?.into_iter();
            things.extend(entries.map(|entry| (Thing::Name, entry.name.0)));
        }
        Ok(bytes + self.room_of(things)?)
    }
}
