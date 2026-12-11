//! Orphaned trees: a lease whose lock is free while its unit still holds processes, because its
//! launcher was killed before it could end them. Its room stays charged while the tree runs, so
//! the queue ends the tree once its launcher is proved dead.
//!
//! Under the admission lock, a lease whose lock is free and whose recorded launcher is dead by its
//! process ID and birth is claimed in `cleanup/<run>.orphan`. Outside the lock, a waiter ends the
//! tree of each claimed lease through the backend that names its unit, which checks the death
//! again and stops only processes it proves are the unit's. The next scan finds the unit empty
//! and frees the room the usual way. Only the admission scan writes a claim that asks for a stop,
//! and only after both checks, so a lease whose lock is held, or whose launcher lives or cannot be
//! proved dead, is never stopped. A stop sent twice is harmless, so racing sweepers end a tree
//! once and leave the claim in one of its states.

use super::super::entries::{Liveness, list_where, liveness, remove};
use super::super::{Admission, LaunchPhase, LaunchRecord, Store};
use fastgate_base::RunId;
use fastgate_base::process::Identity;
use fastgate_diag::{Diagnostic, codes::queue as code};
use fastgate_exec::isolation::Backend;
use fastgate_exec::isolation::handle::{Handle, Presence, Swept};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Where an orphaned lease stands with the sweeper.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", content = "why", rename_all = "snake_case")]
pub(crate) enum Orphan {
    /// Its launcher answers for its tree, or nothing proves otherwise. No claim is kept.
    Supervised,
    /// Its lock is free and its launcher is dead: its tree is to be ended.
    Claimed,
    /// A stop went to its tree; a later scan shows whether the tree is gone.
    Sent,
    /// Its tree is gone, so its room comes back the usual way. No claim is kept.
    Cleared,
    /// Its unit or its launcher could not be read; it is looked at again by the next scan.
    Unknown(String),
}

/// One thing the sweeper saw of a lease.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Seen {
    /// Its lock is held, its launcher lives, or its unit cannot be proved to be only the run's.
    Watched,
    /// Its lock is free, its unit holds processes, and its launcher is proved dead.
    Abandoned,
    /// A stop went to every process of its unit.
    Sent,
    /// Its unit holds nothing more, or the lease is gone.
    Empty,
    /// Its lock, its unit or its launcher could not be read.
    Unreadable(String),
}

/// A move the orphan machine does not allow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Refused {
    pub from: &'static str,
    pub seen: &'static str,
}

impl Orphan {
    fn name(&self) -> &'static str {
        match self {
            Self::Supervised => "supervised",
            Self::Claimed => "claimed",
            Self::Sent => "sent",
            Self::Cleared => "cleared",
            Self::Unknown(_) => "unknown",
        }
    }

    /// The state after `seen`. A stop is never reported for a lease that was not claimed, and a
    /// cleared lease takes nothing more.
    pub(crate) fn advance(&self, seen: Seen) -> Result<Self, Refused> {
        let refused = |seen: &Seen| Refused {
            from: self.name(),
            seen: seen.name(),
        };
        match (self, seen) {
            (Self::Cleared, seen) => Err(refused(&seen)),
            (Self::Supervised, seen @ Seen::Sent) => Err(refused(&seen)),
            (Self::Supervised, Seen::Watched | Seen::Empty | Seen::Unreadable(_)) => {
                Ok(Self::Supervised)
            }
            (_, Seen::Watched) => Ok(Self::Supervised),
            (_, Seen::Abandoned) => Ok(Self::Claimed),
            (_, Seen::Sent) => Ok(Self::Sent),
            (_, Seen::Empty) => Ok(Self::Cleared),
            (_, Seen::Unreadable(why)) => Ok(Self::Unknown(why)),
        }
    }

    /// Whether a claim file is kept for this state.
    fn kept(&self) -> bool {
        matches!(self, Self::Claimed | Self::Sent | Self::Unknown(_))
    }
}

impl Seen {
    fn name(&self) -> &'static str {
        match self {
            Self::Watched => "watched",
            Self::Abandoned => "abandoned",
            Self::Sent => "sent",
            Self::Empty => "empty",
            Self::Unreadable(_) => "unreadable",
        }
    }
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "an orphan at {} cannot take {}", self.from, self.seen)
    }
}

/// What one look at a lease shows: its lock first, then its unit, then its launcher. A lease is
/// abandoned only when its lock is free, its unit holds processes, the backend could prove which
/// processes are the unit's, and its launcher is proved dead; any of those unread is unreadable.
pub(crate) fn look(
    lock: Liveness,
    phase: Result<&LaunchPhase, String>,
    presence: impl FnOnce() -> Presence,
    sweepable: impl FnOnce(&Handle, &Identity) -> Result<(), String>,
    dead: impl FnOnce(&Identity) -> Result<bool, String>,
) -> Seen {
    match lock {
        Liveness::Dead => {}
        Liveness::Gone => return Seen::Empty,
        Liveness::Unknown(why) => return Seen::Unreadable(why),
        Liveness::Alive | Liveness::Retiring => return Seen::Watched,
    }
    match presence() {
        Presence::Present => {}
        Presence::Absent | Presence::Retiring => return Seen::Empty,
        Presence::Unknown(why) => return Seen::Unreadable(why),
    }
    let phase = match phase {
        Ok(phase) => phase,
        Err(why) => return Seen::Unreadable(why),
    };
    let LaunchPhase::Started {
        supervisor: Some(supervisor),
        unit: Some(unit),
    } = phase
    else {
        return Seen::Watched;
    };
    if sweepable(unit, supervisor).is_err() {
        return Seen::Watched;
    }
    match dead(supervisor) {
        Ok(true) => Seen::Abandoned,
        Ok(false) => Seen::Watched,
        Err(why) => Seen::Unreadable(why),
    }
}

/// What a sweep of one unit did, as the sweeper saw it.
pub(crate) fn swept(result: Result<Swept, String>) -> Seen {
    match result {
        Ok(Swept::Sent) => Seen::Sent,
        Ok(Swept::Gone(_)) => Seen::Empty,
        Err(why) => Seen::Unreadable(why),
    }
}

/// What ends one claimed tree: given its unit, its dead supervisor and its launcher's ledger.
pub(crate) type Sweep<'a> = dyn Fn(&Handle, &Identity, Option<&Path>) -> Result<Swept, String> + 'a;

#[cfg(test)]
thread_local! {
    /// How many times this thread began a sweep of the claimed leases.
    pub(crate) static SWEEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// `cleanup/<run>.orphan`: the run's lease as its record named it when it was claimed, and where
/// it stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Claim {
    registered: Option<u64>,
    supervisor: Option<(u32, u64)>,
    #[serde(flatten)]
    state: Orphan,
}

impl Claim {
    /// Whether this claim was made for the lease `record` describes now.
    fn names(&self, record: &LaunchRecord) -> bool {
        self.registered == record.registered && self.supervisor == record.supervisor
    }
}

impl Store {
    /// Looks again at every lease the scan found free but still occupied, and at every claimed
    /// one, and moves each claim as the look says. Called under the admission lock, so only this
    /// step writes a claim that asks for a stop. Each lease is looked at even when another fails;
    /// the first failure is returned.
    pub(crate) fn claim_orphans(
        &self,
        _: &Admission,
        unattended: &[PathBuf],
    ) -> fastgate_diag::Result<()> {
        let mut runs: BTreeSet<RunId> = unattended.iter().filter_map(|p| run_of(p)).collect();
        runs.extend(self.orphan_claims()?.iter().filter_map(|p| run_of(p)));
        let mut first = Ok(());
        for run in runs {
            let looked = self.look_again(&run);
            if first.is_ok() {
                first = looked;
            }
        }
        first
    }

    fn look_again(&self, run: &RunId) -> fastgate_diag::Result<()> {
        let record = self.launch_record(run).map_err(|d| d.cause);
        let record =
            record.and_then(|r| r.ok_or_else(|| format!("run {run} has no launch record")));
        let phase = record.as_ref().map(LaunchPhase::read).map_err(Clone::clone);
        let seen = look(
            liveness(&self.lease_path(run)),
            phase.as_ref().map_err(Clone::clone),
            || match &record {
                Ok(record) => self.launch_presence(record),
                Err(why) => Presence::Unknown(why.clone()),
            },
            |unit, supervisor| Backend::naming(unit)?.sweepable(unit, supervisor),
            fastgate_exec::isolation::sweep::proved_dead,
        );
        let held = self.read_claim(run);
        let current = match (&held, &record) {
            (Some(claim), Ok(record)) if claim.names(record) => claim.state.clone(),
            (Some(claim), Err(_)) => claim.state.clone(),
            _ => Orphan::Supervised,
        };
        let next = current.advance(seen).map_err(refused)?;
        let claim = match (&record, held) {
            (Ok(record), _) => Claim {
                registered: record.registered,
                supervisor: record.supervisor,
                state: next,
            },
            (Err(_), Some(held)) => Claim {
                state: next,
                ..held
            },
            (Err(_), None) => return Ok(()),
        };
        self.keep_claim(run, &claim)
    }

    /// Ends the tree of every claimed lease, outside the admission lock. A lease is swept only if
    /// its lock is still free and its record still names the run the claim was made for; the
    /// backend checks its launcher's death again before it stops anything. Once the caller's
    /// deadline has passed no further lease is swept, and its claim waits for a later attempt.
    pub(crate) fn sweep_orphans(&self) {
        self.sweep_orphans_with(&|unit, supervisor, ledger| {
            Backend::naming(unit).and_then(|backend| backend.sweep(unit, supervisor, ledger))
        });
    }

    /// As [`sweep_orphans`](Self::sweep_orphans), ending each tree with `sweep`, which is given
    /// the unit, its dead supervisor and its launcher's ledger.
    pub(crate) fn sweep_orphans_with(&self, sweep: &Sweep<'_>) {
        #[cfg(test)]
        SWEEPS.with(|n| n.set(n.get() + 1));
        let Ok(claims) = self.orphan_claims() else {
            return;
        };
        let deadline = fastgate_base::bounded_io::call_deadline();
        for path in claims {
            if deadline.is_some_and(|end| std::time::Instant::now() >= end) {
                return;
            }
            let Some(run) = run_of(&path) else { continue };
            let Some(claim) = self.read_claim(&run) else {
                continue;
            };
            if claim.state != Orphan::Claimed {
                continue;
            }
            let seen = self.sweep_one(&run, &claim, sweep);
            // A claim that changed meanwhile was moved by a later look, which stands.
            if self.read_claim(&run).as_ref() == Some(&claim)
                && let Ok(next) = claim.state.advance(seen)
            {
                let _ = self.keep_claim(
                    &run,
                    &Claim {
                        state: next,
                        ..claim
                    },
                );
            }
        }
    }

    fn sweep_one(&self, run: &RunId, claim: &Claim, sweep: &Sweep<'_>) -> Seen {
        match liveness(&self.lease_path(run)) {
            Liveness::Dead => {}
            Liveness::Gone => return Seen::Empty,
            Liveness::Unknown(why) => return Seen::Unreadable(why),
            Liveness::Alive | Liveness::Retiring => return Seen::Watched,
        }
        let record = match self.launch_record(run) {
            Ok(Some(record)) if claim.names(&record) => record,
            Ok(_) => return Seen::Watched,
            Err(d) => return Seen::Unreadable(d.cause),
        };
        match LaunchPhase::read(&record) {
            LaunchPhase::Started {
                supervisor: Some(supervisor),
                unit: Some(unit),
            } => swept(sweep(
                &unit,
                &supervisor,
                self.ledger_of(&record).as_deref(),
            )),
            _ => Seen::Watched,
        }
    }

    /// Writes `claim` for `run`, or removes the file when its state keeps none.
    fn keep_claim(&self, run: &RunId, claim: &Claim) -> fastgate_diag::Result<()> {
        let path = self.orphan_path(run);
        if !claim.state.kept() {
            return remove(&path);
        }
        if self.read_claim(run).as_ref() == Some(claim) {
            return Ok(());
        }
        self.write_cleanup(&path, claim)
    }

    /// `run`'s claim; `None` when there is none or it cannot be read, so a damaged claim is
    /// looked at again from the start.
    fn read_claim(&self, run: &RunId) -> Option<Claim> {
        let bytes = super::super::read_small(&self.orphan_path(run)).ok()??;
        serde_json::from_slice(&bytes).ok()
    }

    fn orphan_claims(&self) -> fastgate_diag::Result<Vec<PathBuf>> {
        list_where(&self.dir("cleanup"), is_orphan)
    }

    fn orphan_path(&self, run: &RunId) -> PathBuf {
        self.dir("cleanup").join(format!("{run}.orphan"))
    }
}

fn is_orphan(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|n| !n.as_encoded_bytes().starts_with(b"."))
        && path.extension().is_some_and(|e| e == "orphan")
}

fn run_of(path: &Path) -> Option<RunId> {
    path.file_stem()
        .and_then(|s| s.to_str())
        .and_then(|s| RunId::new(s).ok())
}

fn refused(fault: Refused) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::UNREADABLE_ENTRY,
        format!("the orphan claim cannot change this way: {fault}"),
    ))
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
