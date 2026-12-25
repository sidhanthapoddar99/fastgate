//! What a new graph takes over from one that has grown too large: the newest green of each target and
//! check, with the lists of the worktrees that used them last. Without them everything would run once
//! more. The write lock is held from the first look at the old graph until the new one has it all, so
//! no failure comes in between.

use crate::format::table::{Keyed, Thing};
use crate::log::payload::Owner;
use crate::model::*;
use crate::{Answer, Graph, Trouble};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// It holds the texts and prints that the numbers of the old graph stand for.
pub(super) struct Carried {
    names: BTreeMap<Name, NewName>,
    sets: BTreeMap<NameSet, NewSet>,
    details: BTreeMap<Detail, NewDetail>,
    results: Vec<(Owner, Outcome)>,
    worktrees: Vec<Tree>,
}

struct Tree {
    path: Print,
    files: Vec<(Name, Print)>,
    used: Vec<(Name, Print)>,
}

/// The numbers of the old graph that what goes over names.
#[derive(Default)]
struct Named {
    names: BTreeSet<Name>,
    sets: BTreeSet<NameSet>,
    details: BTreeSet<Detail>,
}

impl Named {
    fn outcome(&mut self, outcome: &Outcome) {
        self.sets.insert(outcome.reads);
        self.sets.extend(outcome.found.map(|found| found.names));
        self.names
            .extend(outcome.made.iter().map(|(name, _)| *name));
        self.details
            .extend(outcome.details.iter().map(|(_, detail)| *detail));
    }
}

impl Graph {
    /// What stands in this graph and still counts. A target whose newest work has no green that may
    /// answer has nothing to take over, and neither has one that runs now: it may have seen a failure
    /// that is not written yet.
    pub(super) fn carried(&self) -> Answer<Carried> {
        let worktrees = self.worktrees_in_use()?;
        let newest = Self::newest_works(&worktrees);
        let works: Vec<Print> = newest.values().map(|(work, _)| *work).collect();
        let (mut results, mut taken) = (Vec::new(), BTreeSet::new());
        let mut named = Named::default();
        for ((_, (work, tree)), known) in newest.iter().zip(self.look(&works)?) {
            let Some(known) = known else { continue };
            let Some(green) = known.answers(None).iter().max_by_key(|proof| proof.seq) else {
                continue;
            };
            let outcome = Outcome {
                snapshot: None,
                ..green.outcome.clone()
            };
            named.outcome(&outcome);
            named.names.insert(known.name);
            let owner = Owner {
                work: *work,
                name: known.name,
                scope: known.scope,
            };
            results.push((owner, outcome));
            taken.insert(*tree);
        }
        let kept: BTreeSet<Print> = results.iter().map(|(owner, _)| owner.work).collect();
        let mut trees = Vec::new();
        // The list of the one whose files changed last gets the highest number again.
        for worktree in taken.into_iter().rev().map(|at| &worktrees[at]) {
            let tree = self.tree(worktree, &kept)?;
            let names = tree.files.iter().chain(&tree.used).map(|(name, _)| *name);
            named.names.extend(names);
            trees.push(tree);
        }
        self.texts(named, results, trees)
    }

    /// What `worktree` used of the works `kept`, and what it notes in the same way and is no work.
    fn tree(&self, worktree: &Worktree, kept: &BTreeSet<Print>) -> Answer<Tree> {
        let mut used = Vec::new();
        for (name, work) in &worktree.used {
            if kept.contains(work) || self.stored(*work)?.is_none() {
                used.push((*name, *work));
            }
        }
        let files = self.contents_of(worktree.snapshot)?.into_iter();
        Ok(Tree {
            path: worktree.path,
            files: files.filter(|(_, text)| *text != Print::ABSENT).collect(),
            used,
        })
    }

    fn texts(
        &self,
        mut named: Named,
        results: Vec<(Owner, Outcome)>,
        worktrees: Vec<Tree>,
    ) -> Answer<Carried> {
        let prints = self.prints_of(Thing::Set, named.sets.iter().map(|set| set.0).collect())?;
        let mut sets = BTreeMap::new();
        for set in named.sets {
            let entries = self.entries_of(set)?;
            named.names.extend(entries.iter().map(|entry| entry.name));
            let print = self.print(&prints, set.0)?;
            sets.insert(set, NewSet { print, entries });
        }
        let prints = self.prints_of(Thing::Name, named.names.iter().map(|it| it.0).collect())?;
        let mut names = BTreeMap::new();
        for name in named.names {
            let (kind, text) = self.text_of(name)?;
            let print = self.print(&prints, name.0)?;
            names.insert(name, NewName { kind, print, text });
        }
        let numbers = named.details.iter().map(|it| it.0).collect();
        let prints = self.prints_of(Thing::Detail, numbers)?;
        let mut details = BTreeMap::new();
        for detail in named.details {
            let (version, bytes) = self.detail_of(detail)?;
            let print = self.print(&prints, detail.0)?;
            let new = NewDetail {
                print,
                version,
                bytes,
            };
            details.insert(detail, new);
        }
        Ok(Carried {
            names,
            sets,
            details,
            results,
            worktrees,
        })
    }

    fn print(&self, prints: &HashMap<u32, Print>, number: u32) -> Answer<Print> {
        let print = prints.get(&number).copied();
        print.ok_or_else(|| self.spoiled("a number without its print"))
    }

    /// The prints of the things with these `numbers`. The graph finds a number by its print only, so
    /// this goes through all of them.
    fn prints_of(&self, thing: Thing, numbers: BTreeSet<u32>) -> Answer<HashMap<u32, Print>> {
        let mut prints = HashMap::with_capacity(numbers.len());
        let mut keep = |print: u128, number: u32| {
            if numbers.contains(&number) {
                prints.insert(number, Print::from_key(print));
            }
        };
        for pack in &self.packs {
            pack.each_keyed(Keyed::Number(thing), 0..=u128::MAX, |print, number| {
                if let Some(number) = number.first_chunk() {
                    keep(print, u32::from_le_bytes(*number));
                }
            })?;
        }
        for (print, number) in &self.news.numbers[thing.place()] {
            keep(*print, *number);
        }
        Ok(prints)
    }

    /// Writes what was `carried` into this new graph. The write lock is held. The results come last
    /// and all at once, so whatever breaks this off leaves only things that nothing points at.
    pub(super) fn take_over(&mut self, carried: Carried) -> Answer<()> {
        let (names, texts): (Vec<Name>, _) = carried.names.into_iter().unzip();
        let (details, bytes): (Vec<Detail>, _) = carried.details.into_iter().unzip();
        let piece = Piece {
            names: texts,
            details: bytes,
            ..Piece::default()
        };
        let added = self.write_locked(&piece, false)?;
        let mut new = Numbers {
            names: names.into_iter().zip(added.names).collect(),
            details: details.into_iter().zip(added.details).collect(),
            sets: HashMap::new(),
        };
        let (sets, mut lists): (Vec<NameSet>, Vec<NewSet>) = carried.sets.into_iter().unzip();
        for entry in lists.iter_mut().flat_map(|set| &mut set.entries) {
            entry.name = new.name(entry.name)?;
        }
        let files = carried.worktrees.iter().map(|tree| {
            Ok(NewSnapshot {
                parent: None,
                files: new.pairs(&tree.files)?,
            })
        });
        let piece = Piece {
            sets: lists,
            snapshots: files.collect::<Answer<_>>()?,
            ..Piece::default()
        };
        let added = self.write_locked(&piece, false)?;
        new.sets = sets.into_iter().zip(added.sets).collect();
        self.results(
            &new,
            carried.results,
            carried.worktrees.iter().zip(added.snapshots),
        )
    }

    fn results<'t>(
        &mut self,
        new: &Numbers,
        results: Vec<(Owner, Outcome)>,
        worktrees: impl Iterator<Item = (&'t Tree, Snapshot)>,
    ) -> Answer<()> {
        let worktrees = worktrees.map(|(tree, snapshot)| {
            Ok(Worktree {
                path: tree.path,
                snapshot,
                used: new.pairs(&tree.used)?,
            })
        });
        let piece = Piece {
            worktrees: worktrees.collect::<Answer<_>>()?,
            ..Piece::default()
        };
        let written = self.write_frame(false, |writing| {
            for (owner, green) in results {
                let name = new.name(owner.name)?;
                writing.carried(Owner { name, ..owner }, &new.outcome(green)?)?;
            }
            writing.records(&piece)
        });
        written.map(|_| ())
    }
}

/// The numbers in the new graph, by those in the old one.
struct Numbers {
    names: HashMap<Name, Name>,
    sets: HashMap<NameSet, NameSet>,
    details: HashMap<Detail, Detail>,
}

impl Numbers {
    fn name(&self, old: Name) -> Answer<Name> {
        let new = self.names.get(&old).copied();
        new.ok_or(Trouble::Unknown("name"))
    }

    fn set(&self, old: NameSet) -> Answer<NameSet> {
        let new = self.sets.get(&old).copied();
        new.ok_or(Trouble::Unknown("set"))
    }

    fn pairs(&self, old: &[(Name, Print)]) -> Answer<Vec<(Name, Print)>> {
        let new = |(name, print): &(Name, Print)| Ok((self.name(*name)?, *print));
        old.iter().map(new).collect()
    }

    fn outcome(&self, old: Outcome) -> Answer<Outcome> {
        let found = old.found.map(|found| {
            let names = self.set(found.names)?;
            Ok(Found { names, ..found })
        });
        let details = old.details.iter().map(|(says, detail)| {
            let new = self.details.get(detail).copied();
            Ok((*says, new.ok_or(Trouble::Unknown("detail"))?))
        });
        Ok(Outcome {
            reads: self.set(old.reads)?,
            found: found.transpose()?,
            made: self.pairs(&old.made)?,
            details: details.collect::<Answer<_>>()?,
            ..old
        })
    }
}
