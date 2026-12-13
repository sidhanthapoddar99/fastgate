//! The Cargo output folders whose builds the run funds with the threads of the whole Rust targets
//! that write them. Each such target joins its folder's ledger in the run's folder with its
//! threads before its worker starts, and each of its builds then takes the threads the ledger shows
//! idle: its own and those of the targets that wait.
//!
//! A target's threads go back to the lease only once no build can count them. The target must be
//! shown retired. While another target of its folder still waits to build, its threads stay, to
//! fund that build. Then the ledger records that it left, and its width goes back once no funded
//! build of the folder runs, because one that started before may have counted it. Until then it
//! keeps its width as pooled.

use super::share::TargetShare;
use fastgate_base::fs::claimed::Claimed as Folder;
use fastgate_lang_rust::builds::funded::Ledger;
use fastgate_workspace::config::JobId;
use std::collections::BTreeMap;

/// The run's output folder ledgers and the targets that joined them.
pub(super) struct Folders {
    run: Folder,
    ledgers: BTreeMap<String, Ledger>,
    members: BTreeMap<JobId, Joined>,
}

/// One target in its output folder's ledger.
struct Joined {
    key: String,
    member: String,
    threads: u32,
    /// The ledger says its threads fund no build from now on.
    left: bool,
    /// Its width went back to the lease.
    returned: bool,
}

impl Folders {
    pub(super) fn new(run: Folder) -> Self {
        Self {
            run,
            ledgers: BTreeMap::new(),
            members: BTreeMap::new(),
        }
    }

    /// Joins `id`, which runs as `member` on `threads` threads, to output folder `key`'s ledger.
    /// `false` when it could not, so the target's builds stay on its own share.
    pub(super) fn join(&mut self, id: &JobId, key: &str, member: &str, threads: u32) -> bool {
        if !self.ledgers.contains_key(key) {
            let Ok(ledger) = Ledger::make(&self.run, key) else {
                return false;
            };
            self.ledgers.insert(key.to_owned(), ledger);
        }
        if self.ledgers[key].join(member, threads).is_err() {
            return false;
        }
        self.members.insert(
            id.clone(),
            Joined {
                key: key.to_owned(),
                member: member.to_owned(),
                threads,
                left: false,
                returned: false,
            },
        );
        true
    }

    /// The threads `id`'s output folder holds for its builds, when `id` joined one: the width of
    /// every member whose width has not gone back.
    pub(super) fn build_threads(&self, id: &JobId) -> Option<u32> {
        let key = &self.members.get(id)?.key;
        Some(
            self.members
                .values()
                .filter(|joined| &joined.key == key && !joined.returned)
                .map(|joined| joined.threads)
                .sum(),
        )
    }

    /// Whether `id` is in a ledger whose builds may still count its threads.
    pub(super) fn holds(&self, id: &JobId) -> bool {
        self.members.get(id).is_some_and(|joined| !joined.returned)
    }

    /// Whether a target of output folder `key` still holds threads that fund its builds.
    pub(super) fn running(&self, key: &str) -> bool {
        self.members
            .values()
            .any(|joined| joined.key == key && !joined.left)
    }

    /// Takes `id`'s threads out of its ledger at once: its worker never started, or its processes
    /// could not be shown retired, so no build may count its width.
    pub(super) fn leave_now(&mut self, id: &JobId) -> Result<(), String> {
        let Some(joined) = self.members.get_mut(id) else {
            return Ok(());
        };
        self.ledgers[&joined.key].leave(&joined.member)?;
        joined.left = true;
        Ok(())
    }

    /// Records that `id`'s width went back to the lease outside [`Self::release`].
    pub(super) fn returned(&mut self, id: &JobId) {
        if let Some(joined) = self.members.get_mut(id) {
            joined.returned = true;
        }
    }

    /// The pooled members whose width may go back now, each recorded as returned.
    pub(super) fn release(&mut self, shares: &BTreeMap<JobId, TargetShare>) -> Vec<JobId> {
        let keys: Vec<String> = self.ledgers.keys().cloned().collect();
        keys.into_iter()
            .flat_map(|key| self.release_in(&key, shares))
            .collect()
    }

    fn release_in(&mut self, key: &str, shares: &BTreeMap<JobId, TargetShare>) -> Vec<JobId> {
        let ledger = &self.ledgers[key];
        let in_folder = |joined: &Joined| joined.key == key && !joined.returned;
        let share = |id: &JobId| shares.get(id);
        let pooled: Vec<JobId> = self
            .members
            .iter()
            .filter(|(id, joined)| {
                in_folder(joined) && matches!(share(id), Some(TargetShare::Pooled { .. }))
            })
            .map(|(id, _)| id.clone())
            .collect();
        // A member whose worker runs and that does not use its threads yet, or follows its group's
        // build, still waits for a build.
        let waits = || {
            self.members.iter().any(|(id, joined)| {
                in_folder(joined)
                    && matches!(
                        share(id),
                        Some(TargetShare::Funded { .. } | TargetShare::Started { .. })
                    )
                    && ledger.waits(&joined.member) != Some(false)
            })
        };
        if pooled.is_empty() || waits() {
            return Vec::new();
        }
        let mut members: Vec<(JobId, &mut Joined)> = self
            .members
            .iter_mut()
            .filter(|(id, _)| pooled.contains(id))
            .map(|(id, joined)| (id.clone(), joined))
            .collect();
        for (_, joined) in &mut members {
            if !joined.left && ledger.leave(&joined.member).is_ok() {
                joined.left = true;
            }
        }
        if ledger.building() {
            return Vec::new();
        }
        members
            .into_iter()
            .filter(|(_, joined)| joined.left)
            .map(|(id, joined)| {
                joined.returned = true;
                id
            })
            .collect()
    }
}

#[cfg(test)]
mod tests;
