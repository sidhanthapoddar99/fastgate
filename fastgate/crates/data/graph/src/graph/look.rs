//! Looking things up: first in the log's news, then in the packed files from the newer to the
//! older. A packed file says all that was known of a print or a number when it was written, so the
//! first one that has it is enough.

use crate::check::Line;
use crate::format::bytes::Bytes;
use crate::format::coding::{each_entry, read_outcome, read_owner};
use crate::format::table::{Keyed, Thing, Whole};
use crate::log::payload::{Owner, read_scope};
use crate::model::*;
use crate::pack::Pack;
use crate::{Answer, Graph, Trouble};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

/// All that is stored of a work.
pub(crate) struct Stored {
    pub(crate) owner: Owner,
    pub(crate) outcomes: Vec<Proof>,
}

/// The value of a work in a packed file: its owner, and its outcomes one after another.
fn read_work(value: &[u8], work: Print) -> Option<Stored> {
    let mut b = Bytes(value);
    let (name, scope) = read_owner(&mut b, work)?;
    let mut outcomes = Vec::new();
    while !b.is_empty() {
        outcomes.push(read_outcome(b.sized()?)?);
    }
    let owner = Owner { work, name, scope };
    Some(Stored { owner, outcomes })
}

/// The withdrawals that the packed files know of, of which the newer one comes first.
pub(crate) fn withdrawn_in(packs: &[Pack]) -> Answer<BTreeMap<Name, Seq>> {
    let mut all = BTreeMap::new();
    for pack in packs.iter().rev() {
        pack.whole(Whole::Withdrawn, |block| {
            let mut b = Bytes(block);
            while !b.is_empty() {
                all.insert(Name(b.small()?), Seq(b.number()?));
            }
            Some(())
        })?;
    }
    Ok(all)
}

impl Graph {
    pub(crate) fn spoiled(&self, what: &'static str) -> Trouble {
        self.log.spoiled(what)
    }

    /// What the packed files keep under a print.
    pub(crate) fn packed(&self, table: Keyed, key: u128) -> Answer<Option<&[u8]>> {
        for pack in &self.packs {
            if let Some(value) = pack.keyed(table, key)? {
                return Ok(Some(value));
            }
        }
        Ok(None)
    }

    /// Brings what the packed files keep under `keys` into memory. An older file is not asked for
    /// what a newer one has.
    pub(crate) fn load(&self, table: Keyed, keys: impl Iterator<Item = u128>) -> Answer<()> {
        let Some((oldest, newer)) = self.packs.split_last() else {
            return Ok(());
        };
        let mut keys: Vec<u128> = keys.collect();
        for pack in newer {
            pack.load_keyed(table, keys.iter().copied())?;
            let mut missing = Vec::new();
            for key in keys {
                if pack.keyed(table, key)?.is_none() {
                    missing.push(key);
                }
            }
            keys = missing;
        }
        oldest.load_keyed(table, keys.into_iter())
    }

    /// One thing by its number.
    pub(crate) fn thing(&self, thing: Thing, number: u32) -> Answer<Cow<'_, [u8]>> {
        if let Some(value) = self.news.thing(thing, number) {
            return Ok(Cow::Borrowed(value));
        }
        for pack in &self.packs {
            if pack.numbers(thing).contains(&number) {
                return pack.thing(thing, number);
            }
        }
        Err(Trouble::Unknown(thing.word()))
    }

    /// Refuses a number that was never given out.
    pub(crate) fn known(&self, thing: Thing, number: u32) -> Answer<()> {
        match number < self.news.next(thing) {
            true => Ok(()),
            false => Err(Trouble::Unknown(thing.word())),
        }
    }

    /// The number of a printed thing.
    pub(crate) fn number(&self, thing: Thing, print: Print) -> Answer<Option<u32>> {
        if let Some(&number) = self.news.numbers[thing.place()].get(&print.key()) {
            return Ok(Some(number));
        }
        let packed = self.packed(Keyed::Number(thing), print.key())?;
        let number = packed.map(|bytes| bytes.first_chunk().copied().map(u32::from_le_bytes));
        number
            .map(|n| n.ok_or_else(|| self.spoiled("a number")))
            .transpose()
    }

    pub(crate) fn stored(&self, work: Print) -> Answer<Option<Stored>> {
        let packed = self.packed(Keyed::Work, work.key())?;
        let read = |value| read_work(value, work).ok_or_else(|| self.spoiled("a work"));
        let mut stored = packed.map(read).transpose()?;
        if let Some(news) = self.news.works.get(&work.key()) {
            let stored = stored.get_or_insert_with(|| Stored {
                owner: news.owner,
                outcomes: Vec::new(),
            });
            for span in &news.outcomes {
                let outcome = read_outcome(self.news.at(span));
                let outcome = outcome.ok_or_else(|| self.spoiled("an outcome"))?;
                stored.outcomes.push(outcome);
            }
        }
        Ok(stored)
    }

    /// The last red of a scope and its open attempts, oldest first.
    pub(crate) fn scope(&self, scope: Print) -> Answer<(Seq, Vec<Open>)> {
        let packed = self.packed(Keyed::Scope, scope.key())?;
        let read = |value| read_scope(value).ok_or_else(|| self.spoiled("a scope"));
        let (mut last_red, mut open) = packed.map(read).transpose()?.unwrap_or_default();
        if let Some(news) = self.news.scopes.get(&scope.key()) {
            news.onto(&mut last_red, &mut open);
        }
        open.sort_unstable();
        Ok((last_red, open))
    }

    /// The attempts of `run` that have not ended, for a process that outlives it. It reads every
    /// scope, so ask only when a run was lost.
    pub fn open_of(&mut self, run: u64) -> Answer<Vec<Attempt>> {
        self.refresh()?;
        let mut scopes: BTreeSet<u128> = self.news.scopes.keys().copied().collect();
        for pack in &self.packs {
            pack.each_keyed(Keyed::Scope, 0..=u128::MAX, |key, _| {
                scopes.insert(key);
            })?;
        }
        let mut found = Vec::new();
        for scope in scopes.into_iter().map(Print::from_key) {
            let (_, open) = self.scope(scope)?;
            let open = open.into_iter().filter(|open| open.run == run);
            found.extend(open.map(|open| Attempt {
                work: open.work,
                scope,
                started: open.started,
            }));
        }
        Ok(found)
    }

    /// When the proofs of a name were last withdrawn.
    pub(crate) fn withdrawn(&self, name: Name) -> Seq {
        let news = self.news.withdrawn.get(&name);
        let seq = news.or_else(|| self.withdrawn.get(&name));
        seq.copied().unwrap_or_default()
    }

    /// What stands against the outcomes of a work.
    pub(crate) fn line(&self, owner: Owner) -> Answer<(Line, Vec<Open>)> {
        let (last_red, open) = self.scope(owner.scope)?;
        let withdrawn = self.withdrawn(owner.name);
        let line = Line {
            last_red,
            withdrawn,
        };
        Ok((line, open))
    }

    /// What is known of each work, from what was read of the log so far.
    pub(crate) fn look(&self, works: &[Print]) -> Answer<Vec<Option<Work>>> {
        self.load(Keyed::Work, works.iter().map(|w| w.key()))?;
        let stored: Vec<_> = works
            .iter()
            .map(|&work| self.stored(work))
            .collect::<Answer<_>>()?;
        let scopes = stored.iter().flatten().map(|s| s.owner.scope.key());
        self.load(Keyed::Scope, scopes)?;
        let known = |stored: Stored| {
            let (line, open) = self.line(stored.owner)?;
            Ok(Work {
                name: stored.owner.name,
                scope: stored.owner.scope,
                last_red: line.last_red,
                withdrawn: line.withdrawn,
                open,
                proofs: line.counting(&stored.outcomes),
                last: stored.outcomes.into_iter().max_by_key(|p| p.seq),
            })
        };
        let works = stored.into_iter().map(|s| s.map(known).transpose());
        works.collect()
    }

    pub(crate) fn numbers_of(&self, names: &[Print]) -> Answer<Vec<Option<Name>>> {
        self.load(Keyed::Number(Thing::Name), names.iter().map(|p| p.key()))?;
        let number = |&print| Ok(self.number(Thing::Name, print)?.map(Name));
        names.iter().map(number).collect()
    }

    pub(crate) fn entries_of(&self, set: NameSet) -> Answer<Vec<Entry>> {
        let value = self.thing(Thing::Set, set.0)?;
        let mut entries = Vec::new();
        let whole = each_entry(&value, |role, name| {
            let name = Name(name);
            entries.push(Entry { role, name });
        });
        whole.ok_or_else(|| self.spoiled("a set"))?;
        Ok(entries)
    }

    pub(crate) fn detail_of(&self, detail: Detail) -> Answer<(u16, Vec<u8>)> {
        let value = self.thing(Thing::Detail, detail.0)?;
        let (version, bytes) = value
            .split_first_chunk()
            .ok_or_else(|| self.spoiled("a detail"))?;
        Ok((u16::from_le_bytes(*version), bytes.to_vec()))
    }

    pub(crate) fn text_of(&self, name: Name) -> Answer<(u8, Vec<u8>)> {
        let value = self.thing(Thing::Name, name.0)?;
        let (kind, text) = value.split_first().ok_or_else(|| self.spoiled("a name"))?;
        Ok((*kind, text.to_vec()))
    }
}
