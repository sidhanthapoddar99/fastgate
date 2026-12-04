//! Attempts: `pending/<W>/<id>.begin` is durable before a run of recipe W starts, and
//! `<id>.end` is written once the run's outcome is durable. Neither is removed while the generation
//! lives, so a reader that lists the folder twice sees every attempt that began or ended between.

use crate::Store;
use crate::disk::ids::{now_ms, random_id};
use crate::disk::layout::{attempt_id, begin_name, digest_name, end_name, parse_attempt_mark};
use crate::disk::{Folder, file};
use crate::error::{At, damaged, io};
use fastgate_tree::Digest;
use std::collections::BTreeSet;

/// One attempt of a recipe, begun. End it once the run's outcome is durable: its pass published,
/// its refusal written, or nothing to store because it was cancelled, partial or not retired. An
/// attempt whose writer dies keeps its begin with no end, and the recipe stays unresolved in this
/// generation, because the dead run may have failed.
#[must_use = "an attempt never ended leaves its recipe unresolved"]
pub struct Attempt<'s> {
    store: &'s Store,
    weak: Digest,
    id: String,
}

/// The attempts of one recipe: those begun and those ended, by ID.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Attempts {
    begun: BTreeSet<String>,
    ended: BTreeSet<String>,
    malformed: bool,
}

impl Store {
    /// Begins an attempt of recipe `weak`: its begin mark is durable when this returns.
    pub fn begin(&self, weak: &Digest) -> fastgate_diag::Result<Attempt<'_>> {
        let folder = self.attempt_folder(weak)?;
        let random = random_id().at(folder.path(), "given an attempt ID")?;
        let id = attempt_id(now_ms(), &random);
        let name = begin_name(&id);
        let path = folder.join(&name);
        let body = format!("pid {}\n", std::process::id());
        if !file::create_mark(&folder, &name, body.as_bytes()).at(&path, "written")? {
            let taken = std::io::Error::other("another attempt took its random ID");
            return Err(io(&path, "written", &taken));
        }
        Ok(Attempt {
            store: self,
            weak: *weak,
            id,
        })
    }

    /// The attempts of recipe `weak` in this handle's generation, read without a lock.
    pub fn attempts(&self, weak: &Digest) -> fastgate_diag::Result<Attempts> {
        let pending = &self.live.pending;
        let name = digest_name(weak.as_bytes());
        let path = pending.join(&name);
        let Some(folder) = pending.child_if_present(&name).at(&path, "opened")? else {
            return Ok(Attempts::default());
        };
        let mut attempts = Attempts::default();
        for entry in folder.names().at(&path, "listed")? {
            let Some((id, is_end)) = parse_attempt_mark(&entry) else {
                continue;
            };
            let size = folder
                .file_size(&entry)
                .at(&folder.join(&entry), "checked")?;
            attempts.add(id, is_end, size);
        }
        Ok(attempts)
    }

    /// The recipe's attempt folder, made and flushed when it is new.
    fn attempt_folder(&self, weak: &Digest) -> fastgate_diag::Result<Folder> {
        let pending = &self.live.pending;
        let name = digest_name(weak.as_bytes());
        let path = pending.join(&name);
        pending.make(&name).at(&path, "made")?;
        pending.sync().at(pending.path(), "flushed")?;
        pending.child(&name).at(&path, "opened")
    }
}

impl Attempt<'_> {
    /// Ends the attempt. Call it only once the outcome is durable: a refusal is written first, and
    /// a pass is published first.
    pub fn end(self) -> fastgate_diag::Result<()> {
        let pending = &self.store.live.pending;
        let recipe = digest_name(self.weak.as_bytes());
        let folder = pending
            .child(&recipe)
            .at(&pending.join(&recipe), "opened")?;
        let name = end_name(&self.id);
        let path = folder.join(&name);
        if !file::create_mark(&folder, &name, b"").at(&path, "written")? {
            return Err(damaged(
                &path,
                "an end mark already exists for this active attempt",
            ));
        }
        Ok(())
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn weak(&self) -> &Digest {
        &self.weak
    }

    /// An attempt belongs to the exact handle that began it, including its pinned generation.
    pub(crate) fn belongs_to(&self, store: &Store) -> bool {
        std::ptr::eq(self.store, store)
    }

    pub(super) fn belongs_to_generation(&self, identity: (u64, u64), generation: u64) -> bool {
        self.store.live.identity == identity && self.store.generation() == generation
    }
}

impl Attempts {
    fn add(&mut self, id: &str, is_end: bool, size: Option<u64>) {
        match (is_end, size) {
            (true, Some(0)) => {
                self.ended.insert(id.to_owned());
            }
            (false, Some(_)) => {
                self.begun.insert(id.to_owned());
            }
            _ => self.malformed = true,
        }
    }

    pub(crate) fn completed(&self, id: &str) -> bool {
        self.begun.contains(id) && self.ended.contains(id)
    }

    /// Whether the listing contains only well-formed pairs of begin and end marks.
    pub fn is_resolved(&self) -> bool {
        !self.malformed && self.begun == self.ended
    }

    /// Only an exact, well-formed beginning without its end can be exempted by its owner.
    pub(super) fn resolved_except(&self, id: &str) -> bool {
        !self.malformed
            && self.begun.contains(id)
            && !self.ended.contains(id)
            && self.begun.len() == self.ended.len() + 1
            && self.ended.is_subset(&self.begun)
    }

    /// How many attempts began and have not ended.
    pub fn unresolved(&self) -> usize {
        self.begun.difference(&self.ended).count()
    }

    /// How many attempts began.
    pub fn begun(&self) -> usize {
        self.begun.len()
    }
}
