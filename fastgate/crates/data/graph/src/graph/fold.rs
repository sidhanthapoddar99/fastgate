//! Moving the log into the packed files, while others go on reading and writing.
//!
//! The news go into a small packed file in the middle, and the large one below it is only written
//! anew when that one has grown to a good part of it. Once the large one is large enough it stays as
//! it is, and the middle one becomes a new large one on top of it. So a fold writes no more in a
//! graph of gigabytes than in a small one.
//!
//! The write lock is held only while the last few frames are copied, and no sync is waited for in
//! that time. Until the new log is in use, nothing has changed for anyone, and a fold that dies at
//! any step leaves files that the next one removes.

use crate::Answer;
use crate::check::Line;
use crate::format::coding::{put_outcome, put_owner};
use crate::format::disk::{flush_folder, remove};
use crate::format::links::{put_links, read_links};
use crate::format::table::{KEYED, Keyed, THINGS, Thing, Whole};
use crate::graph::files::{Lock, Member, log_path, members, pack_path};
use crate::log::payload::put_scope;
use crate::log::{Head, Log, Mark};
use crate::model::*;
use crate::pack::{Changes, Halt, Pack, Writer};
use crate::{Folded, Graph};
use std::path::Path;

/// A large file this small is written anew each time: a second one would only cost lookups. The
/// tests have small graphs and must see all layers too.
const SMALL: u64 = if cfg!(test) { 16 << 10 } else { 4 << 20 };
/// The middle file goes into the large one when it has grown to this part of it.
const PART: u64 = if cfg!(test) { 1 } else { 8 };
/// A large file of this size is not written anew any more. No fold then writes or holds in memory
/// much more than this, which a slow disk takes in the seconds that a fold has. With a smaller size
/// there would be more files, and each costs every lookup a read.
const LARGE: u64 = if cfg!(test) { 64 << 10 } else { 256 << 20 };

/// The packed file that a fold writes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Goal {
    /// The middle one.
    Middle,
    /// The large one, with the middle one in it.
    Large,
    /// A new large one from the middle one, on top of the large one that stays.
    OnTop,
}

/// Removes a file. A log is marked before that, in case that it cannot go: it must not be taken for
/// the graph again.
fn leave(member: Member, path: &Path) -> Answer<()> {
    if let Member::Log(_) = member
        && let Some(Some(log)) = Log::open(path)?
    {
        log.set(Mark::Left)?;
    }
    remove(path)
}

impl Graph {
    pub(crate) fn fold_now(&mut self, stop: &dyn Fn() -> bool) -> Answer<Folded> {
        let Some(_lock) = Lock::Fold.take_if_free(&self.folder)? else {
            return Ok(Folded::Busy);
        };
        self.refresh()?;
        self.sweep()?;
        if self.log.is_empty() {
            return Ok(Folded::Done);
        }
        let number = self.packs.iter().map(Pack::number).max().unwrap_or(0) + 1;
        let goal = self.goal();
        match self.write_pack(number, goal, stop) {
            Ok(()) => {}
            Err(Halt::Asked) => {
                remove(&pack_path(&self.folder, number))?;
                return Ok(Folded::GivenUp);
            }
            Err(Halt::Trouble(trouble)) => {
                // Nothing names it yet, and on a full disk its room is worth more.
                let _ = remove(&pack_path(&self.folder, number));
                return Err(trouble);
            }
        }
        let (base, middle) = match goal {
            Goal::Middle => (self.log.head.base, number),
            Goal::Large | Goal::OnTop => (number, 0),
        };
        let head = Head {
            life: self.log.head.life,
            number: self.log.head.number + 1,
            base,
            middle,
            next: self.news.counts(),
            seq: self.news.seq.0,
        };
        self.change_logs(head)?;
        self.refresh()?;
        self.sweep()?;
        Ok(Folded::Done)
    }

    fn pack(&self, number: u32) -> Option<&Pack> {
        self.packs.iter().find(|pack| pack.number() == number)
    }

    fn goal(&self) -> Goal {
        let len = |number| self.pack(number).map_or(0, Pack::len);
        let base = len(self.log.head.base);
        let news = len(self.log.head.middle) + self.log.len();
        if base >= SMALL && news * PART <= base {
            Goal::Middle
        } else if base < LARGE {
            Goal::Large
        } else {
            Goal::OnTop
        }
    }

    /// Puts a new log in the place of this one: `head` says what its frames stand on, and the
    /// frames that came while the packed file was written go along.
    fn change_logs(&mut self, head: Head) -> Answer<()> {
        let folded = self.news.frames.len();
        let mut new = Log::create(&log_path(&self.folder, head.number), head)?;
        // Most of them before the lock.
        self.read_on()?;
        let taken = self.news.frames.len();
        new.append(&self.news.frames_after(folded))?;
        new.sync()?;
        flush_folder(&self.folder)?;
        let _nobody_writes = Lock::Write.wait(&self.folder)?;
        self.read_on()?;
        if self.news.frames.len() > taken {
            new.append(&self.news.frames_after(taken))?;
        }
        new.set(Mark::Used)
    }

    /// Removes what no log needs: the files of older folds, and of folds that died. What cannot be
    /// removed now is for the next fold. The fold lock is held.
    fn sweep(&self) -> Answer<()> {
        // Until this log is on the disk, a power cut brings the one before it back.
        if !self.log.is_synced()? {
            let _lock = Lock::Sync.wait(&self.folder)?;
            if !self.log.is_synced()? {
                self.log.sync()?;
                self.log.set(Mark::Synced)?;
            }
        }
        let head = &self.log.head;
        for (member, path) in members(&self.folder)? {
            let needed = match member {
                Member::Log(number) => number == head.number,
                Member::Pack(number) => self.pack(number).is_some(),
            };
            // The logs go in their order. Whoever still has an old one open then sees that it is
            // old: the next one is there, or its own is gone.
            if !needed && leave(member, &path).is_err() {
                break;
            }
        }
        Ok(())
    }

    fn write_pack(&self, number: u32, goal: Goal, stop: &dyn Fn() -> bool) -> Result<(), Halt> {
        let base = self.pack(self.log.head.base);
        let middle = self.pack(self.log.head.middle);
        // The file that is copied where nothing changed, one on top whose entries are news too, and
        // the number of the file that the new one stands on.
        let (older, extra, below) = match goal {
            Goal::Middle => (middle, None, 0),
            Goal::Large => (base, middle, base.map_or(0, Pack::below)),
            Goal::OnTop => (middle, None, self.log.head.base),
        };
        let lowest = goal == Goal::Large && below == 0;
        let mut out = Writer::create(&pack_path(&self.folder, number), stop)?;
        for thing in THINGS {
            let mut more = Vec::new();
            if let Some(pack) = extra {
                pack.each_thing(thing, 0, |value| more.push(value.to_vec()))?;
            }
            let first = self.news.first[thing.place()];
            let more = more.iter().map(|v| &**v).chain(self.news.things(thing));
            out.things(thing, older, first, more)?;
        }
        for table in KEYED {
            let mut changes = Changes::default();
            if let Some(pack) = extra {
                pack.each_keyed(table, 0..=u128::MAX, |key, value| {
                    changes.put(key, |out| out.extend_from_slice(value));
                })?;
            }
            self.put_news(table, &mut changes)?;
            changes.sort();
            out.keyed(table, older, &changes, lowest)?;
        }
        self.write_whole_lists(&mut out, older, extra)?;
        out.finish(self.log.head.life, number, below)
    }

    fn write_whole_lists(
        &self,
        out: &mut Writer<'_>,
        older: Option<&Pack>,
        extra: Option<&Pack>,
    ) -> Result<(), Halt> {
        let mut links = self.news.links.clone();
        for pack in older.into_iter().chain(extra) {
            pack.whole(Whole::Links, |block| read_links(block, &mut links))?;
        }
        out.whole(Whole::Links, |each| put_links(&mut links, 4 << 10, each))?;
        // All of them each time, since there are few.
        let mut all = self.withdrawn.clone();
        all.extend(&self.news.withdrawn);
        let mut list = Vec::new();
        for (name, seq) in all {
            crate::format::bytes::put(&mut list, u64::from(name.0));
            crate::format::bytes::put(&mut list, seq.0);
        }
        out.whole(Whole::Withdrawn, |each| each(&list))
    }

    /// Adds what the log says of a table, each entry with all that was known of it before.
    fn put_news(&self, table: Keyed, changes: &mut Changes) -> Answer<()> {
        match table {
            Keyed::Number(thing) => self.put_numbers(thing, changes),
            Keyed::Work => {
                self.load(table, self.news.works.keys().copied())?;
                let scopes = self.news.works.values().map(|w| w.owner.scope.key());
                self.load(Keyed::Scope, scopes)?;
                for &work in self.news.works.keys() {
                    self.put_work(Print::from_key(work), changes)?;
                }
            }
            Keyed::Scope => {
                self.load(table, self.news.scopes.keys().copied())?;
                for &scope in self.news.scopes.keys() {
                    let (last_red, open) = self.scope(Print::from_key(scope))?;
                    changes.put(scope, |out| put_scope(out, last_red, &open));
                }
            }
            Keyed::Worktree => {
                for &path in self.news.worktrees.keys() {
                    let packed = self.packed(table, path)?.unwrap_or_default();
                    let worktree = self.worktree_of(path, packed)?;
                    changes.put(path, |out| {
                        crate::format::bytes::put(out, u64::from(worktree.snapshot.0));
                        crate::format::coding::put_prints(out, &worktree.used);
                    });
                }
            }
        }
        Ok(())
    }

    fn put_numbers(&self, thing: Thing, changes: &mut Changes) {
        for (&print, number) in &self.news.numbers[thing.place()] {
            changes.put(print, |out| out.extend(number.to_le_bytes()));
        }
    }

    /// A work with the outcomes that still say something.
    fn put_work(&self, work: Print, changes: &mut Changes) -> Answer<()> {
        let Some(stored) = self.stored(work)? else {
            return Ok(());
        };
        let (line, _): (Line, _) = self.line(stored.owner)?;
        changes.put(work.key(), |out| {
            put_owner(out, work, stored.owner.name, stored.owner.scope);
            let mut value = Vec::new();
            for proof in line.worth_keeping(&stored.outcomes) {
                value.clear();
                put_outcome(&mut value, &proof.outcome, proof.started, proof.seq);
                crate::format::bytes::put_sized(out, &value);
            }
        });
        Ok(())
    }
}
