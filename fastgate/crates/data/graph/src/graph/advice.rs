//! Questions whose answers decide nothing: what hangs on what, and what a worktree looked like.

use crate::format::bytes::Bytes;
use crate::format::coding::{each_entry, each_print, read_snapshot};
use crate::format::links::{Link, read_links};
use crate::format::table::{Keyed, Thing, Whole};
use crate::model::*;
use crate::{Answer, Graph};
use std::collections::{BTreeMap, HashMap};

/// Numbers, one bit each.
struct Marks(Vec<u64>);

impl Marks {
    fn new(count: u32) -> Self {
        Self(vec![0; count as usize / 64 + 1])
    }

    fn has(&self, n: u32) -> bool {
        self.0[n as usize / 64] >> (n % 64) & 1 == 1
    }

    /// Whether it was not marked before.
    fn mark(&mut self, n: u32) -> bool {
        let new = !self.has(n);
        self.0[n as usize / 64] |= 1 << (n % 64);
        new
    }
}

impl Graph {
    fn all_links(&self) -> Answer<Vec<Link>> {
        let mut links = self.news.links.clone();
        for pack in &self.packs {
            pack.whole(Whole::Links, |block| read_links(block, &mut links))?;
        }
        Ok(links)
    }

    /// Every set, by number.
    fn each_set(&self, mut each: impl FnMut(u32, &[u8]) -> Option<()>) -> Answer<()> {
        let (mut number, mut whole) = (0, Some(()));
        let mut one = |set: &[u8]| {
            whole = whole.and_then(|()| each(number, set));
            number += 1;
        };
        // The older file holds the lower numbers.
        for pack in self.packs.iter().rev() {
            pack.each_thing(Thing::Set, 0, &mut one)?;
        }
        self.news.things(Thing::Set).for_each(&mut one);
        whole.ok_or_else(|| self.spoiled("a set"))
    }

    pub(crate) fn reached(&self, from: &[Name], way: Way) -> Answer<Vec<Name>> {
        let mut marks = Marks::new(self.news.next(Thing::Name));
        let mut fresh = Vec::new();
        for name in from {
            self.known(Thing::Name, name.0)?;
            if marks.mark(name.0) {
                fresh.push(name.0);
            }
        }
        let links = self.all_links()?;
        match way {
            Way::Up => self.climb(&links, &mut marks, fresh)?,
            Way::Down => self.descend(&links, &mut marks, fresh)?,
        }
        let all = 0..self.news.next(Thing::Name);
        Ok(all.filter(|&n| marks.has(n)).map(Name).collect())
    }

    /// One round for each step away: the sets that hold a fresh name, then who read them. A name
    /// that is reached takes what it made and found along.
    fn climb(&self, links: &[Link], marks: &mut Marks, mut fresh: Vec<u32>) -> Answer<()> {
        let mut readers: HashMap<u32, Vec<u32>> = HashMap::new();
        let (mut made, mut found): (HashMap<u32, Vec<u32>>, HashMap<u32, Vec<u32>>) =
            Default::default();
        for link in links {
            let (map, from, to) = match *link {
                Link::Read(name, set) => (&mut readers, set, name),
                Link::Made(name, output) => (&mut made, name, output),
                Link::Found(name, set) => (&mut found, name, set),
            };
            map.entry(from).or_default().push(to);
        }
        while !fresh.is_empty() {
            let mut at = 0;
            while let Some(&name) = fresh.get(at) {
                at += 1;
                for &output in made.get(&name).into_iter().flatten() {
                    if marks.mark(output) {
                        fresh.push(output);
                    }
                }
                for &set in found.get(&name).into_iter().flatten() {
                    for entry in self.entries_of(NameSet(set))? {
                        if marks.mark(entry.name.0) {
                            fresh.push(entry.name.0);
                        }
                    }
                }
            }
            let mut news = Marks::new(self.news.next(Thing::Name));
            for name in fresh.drain(..) {
                news.mark(name);
            }
            self.each_set(|number, set| {
                // One that nobody read any more, or that was reached already, needs no look.
                let Some(names) = readers.get(&number) else {
                    return Some(());
                };
                let mut hit = false;
                each_entry(set, |_, name| hit |= news.has(name))?;
                if hit {
                    fresh.extend(names.iter().filter(|&&name| marks.mark(name)));
                    readers.remove(&number);
                }
                Some(())
            })?;
        }
        Ok(())
    }

    fn descend(&self, links: &[Link], marks: &mut Marks, mut fresh: Vec<u32>) -> Answer<()> {
        let mut read: HashMap<u32, Vec<u32>> = HashMap::new();
        let mut makers: HashMap<u32, Vec<u32>> = HashMap::new();
        for link in links {
            match *link {
                Link::Read(name, set) => read.entry(name).or_default().push(set),
                Link::Made(name, output) => makers.entry(output).or_default().push(name),
                Link::Found(name, set) => {
                    for entry in self.entries_of(NameSet(set))? {
                        makers.entry(entry.name.0).or_default().push(name);
                    }
                }
            }
        }
        while let Some(name) = fresh.pop() {
            for &maker in makers.get(&name).into_iter().flatten() {
                if marks.mark(maker) {
                    fresh.push(maker);
                }
            }
            for set in read.remove(&name).into_iter().flatten() {
                for entry in self.entries_of(NameSet(set))? {
                    if marks.mark(entry.name.0) {
                        fresh.push(entry.name.0);
                    }
                }
            }
        }
        Ok(())
    }

    /// One worktree. However many others there are, only the blocks with its print are read.
    pub(crate) fn worktree_at(&self, path: u128) -> Answer<Option<Worktree>> {
        let packed = self.packed(Keyed::Worktree, path)?;
        if packed.is_none() && !self.news.worktrees.contains_key(&path) {
            return Ok(None);
        }
        self.worktree_of(path, packed.unwrap_or_default()).map(Some)
    }

    /// A worktree, with the news on top of what the packed files say.
    pub(crate) fn worktree_of(&self, path: u128, packed: &[u8]) -> Answer<Worktree> {
        let mut used = BTreeMap::new();
        let mut b = Bytes(packed);
        let read = (|| {
            let snapshot = if b.is_empty() { 0 } else { b.small()? };
            each_print(b, |name, work| {
                used.insert(name, work);
            })?;
            Some(snapshot)
        })();
        let mut snapshot = read.ok_or_else(|| self.spoiled("a worktree"))?;
        if let Some(news) = self.news.worktrees.get(&path) {
            snapshot = news.snapshot;
            used.extend(news.used.iter().map(|(name, work)| (*name, *work)));
        }
        Ok(Worktree {
            path: Print::from_key(path),
            snapshot: Snapshot(snapshot),
            used: used.into_iter().collect(),
        })
    }

    pub(crate) fn all_worktrees(&self) -> Answer<Vec<Worktree>> {
        let mut packed: BTreeMap<u128, Vec<u8>> = BTreeMap::new();
        for pack in self.packs.iter().rev() {
            pack.each_keyed(Keyed::Worktree, 0..=u128::MAX, |path, value| {
                packed.insert(path, value.to_vec());
            })?;
        }
        for &path in self.news.worktrees.keys() {
            packed.entry(path).or_default();
        }
        let all = packed
            .iter()
            .map(|(path, value)| self.worktree_of(*path, value));
        all.collect()
    }

    pub(crate) fn contents_of(&self, at: Snapshot) -> Answer<Vec<(Name, Print)>> {
        let mut files: HashMap<Name, Print> = HashMap::new();
        let mut next = Some(at.0);
        while let Some(number) = next {
            let value = self.thing(Thing::Snapshot, number)?;
            let read = read_snapshot(&value).and_then(|(parent, own)| {
                // What a child says stands, whatever its parents say.
                each_print(own, |name, content| {
                    files.entry(name).or_insert(content);
                })?;
                // A parent is older than its child, so the way up has an end.
                parent.is_none_or(|p| p < number).then_some(parent)
            });
            next = read.ok_or_else(|| self.spoiled("a snapshot"))?;
        }
        files.retain(|_, content| *content != Print::ABSENT);
        let mut files: Vec<_> = files.into_iter().collect();
        files.sort_unstable();
        Ok(files)
    }
}
