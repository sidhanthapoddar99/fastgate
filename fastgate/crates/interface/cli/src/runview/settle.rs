//! Keeping what a finished command leaves in the home's store. A run and a gate do it alike: the
//! answer first, and then one write.

use super::costs::Costs;
use super::record::{History, Kept};
use fastgate_analytics::commands::{self, DiskReading, Ended};
use fastgate_analytics::insights::{self, Observation, track::Warned};
use fastgate_analytics::store::{self, Store};
use fastgate_store::{Home, ProjectId};
use std::path::Path;
use std::time::Duration;

/// How long an interrupted command waits for the store, so Ctrl-C ends it soon.
const INTERRUPTED_WAIT: Duration = Duration::from_secs(1);

/// How long a command with no timings to keep waits for the store. Nothing later needs its costs,
/// so a busy store may not hold its end back for long.
const COSTS_WAIT: Duration = Duration::from_secs(5);

/// What a finished command leaves for later ones.
#[derive(Debug, Default)]
pub(crate) struct Leaves {
    /// The times of its runs, without those that say nothing.
    pub history: Option<History>,
    pub costs: Option<Costs>,
    /// The warnings that it gave.
    pub warned: Option<Warned>,
    /// What only its end knows, for whoever looks for suggestions later.
    pub seen: Observation,
}

impl Leaves {
    /// Keeps it all in one transaction, with the counters of the disks. The answer of the command,
    /// which ends with `exit`, is out by now, so a store that another program holds delays no
    /// answer. The store only serves later commands, so one that cannot be written is a warning.
    pub(crate) fn settle(self, exit: u8) {
        if let Err(fault) = self.keep(exit) {
            crate::frame::emit::write_diagnostic(&fastgate_diag::Diagnostic {
                severity: fastgate_diag::Severity::Warning,
                ..*fault
            });
        }
    }

    /// Whose they are, when the command knew that.
    fn place(&self) -> Option<(Home, ProjectId)> {
        let (home, project) = match (&self.history, &self.costs) {
            (Some(rows), _) => (&rows.home, &rows.project),
            (None, Some(costs)) => (&costs.origin.home, &costs.origin.project),
            (None, None) => return None,
        };
        Some((home.clone(), project.clone()))
    }

    pub(super) fn keep(self, exit: u8) -> fastgate_diag::Result<()> {
        let Some((home, project)) = self.place() else {
            return Ok(());
        };
        let Self {
            mut history,
            mut costs,
            warned,
            mut seen,
        } = self;
        seen.memory.extend(history.iter().flat_map(History::memory));
        insights::note(&home, &project, seen);
        let own = costs.as_ref().map(|costs| costs.command.id.clone());
        let listed = history.as_mut().map(|rows| rows.listed(own.as_deref()));
        let mut listed = listed.unwrap_or_default();
        if let Some(costs) = &mut costs {
            listed.extend(costs.seen_to_end(&listed));
        }
        let runs = history.map(History::kept).transpose()?.unwrap_or_default();
        let runs: Vec<_> = runs.iter().map(Kept::rows).collect();
        if runs.is_empty() && listed.is_empty() && costs.is_none() {
            return Ok(());
        }
        let wait = match exit {
            130 => INTERRUPTED_WAIT,
            _ if runs.is_empty() => COSTS_WAIT,
            _ => store::BUSY_TIMEOUT,
        };
        let done = Ended {
            runs: &runs,
            listed: &listed,
            warned: warned.as_ref(),
            ..Ended::default()
        };
        write(&mut Store::open_brief(&home, wait)?, done, costs, exit)
    }
}

/// Writes `done`, and with `costs` the record of the command that ended with `exit`.
fn write(
    store: &mut Store,
    done: Ended<'_>,
    costs: Option<Costs>,
    exit: u8,
) -> fastgate_diag::Result<()> {
    let Some(mut costs) = costs else {
        return commands::record_ended(store, done);
    };
    let disks = disks([costs.origin.home.root(), &costs.origin.root]);
    let records = costs.records(|project, worktree, before| {
        commands::started_before(store, (project, worktree), before).ok()
    });
    let recipe_cache = costs.recipe_cache;
    let command = costs.settled(exit);
    let ended = Ended {
        recipe_cache,
        command: Some(&command),
        records: Some(&records),
        disks: &disks,
        ..done
    };
    commands::record_ended(store, ended)
}

/// The counters of the disks behind these folders, each disk once. A disk that cannot be read is
/// left out; the view reads it again and says why.
fn disks(folders: [&Path; 2]) -> Vec<DiskReading> {
    let Ok(boot) = fastgate_exec::disk::boot() else {
        return Vec::new();
    };
    let time = |ms: u64| i64::try_from(ms).unwrap_or(i64::MAX);
    let mut found = std::collections::BTreeMap::new();
    for disk in folders
        .into_iter()
        .filter_map(|folder| fastgate_exec::disk::behind(folder).ok())
        .flatten()
    {
        let read_ms = time(fastgate_base::time::now_ms());
        found.entry(disk.id.clone()).or_insert(DiskReading {
            disk: disk.id,
            boot: boot.id.clone(),
            booted_ms: time(boot.at_ms),
            read_ms,
            counter: disk.written,
        });
    }
    found.into_values().collect()
}
