//! Working out a project's suggestions when somebody asks for them. The ends of the runs and gates
//! leave their numbers and no more, so nobody waits for advice that he did not ask for. A look is
//! due only when a run or gate has ended since the last one.

use super::cache::{Held, Saved, known};
use super::detect::{self, Input};
use super::{Configured, Insight, Snapshot, source, track};
use crate::commands::{ShownBy, shown, shown_columns};
use crate::store::COMMANDS_SCHEMA;
use crate::timings::{open_reader_within, read_error};
use crate::{Reader, Store};
use fastgate_store::{Home, ProjectId};
use rusqlite::params;
use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long one project's history may take. Whoever asked waits for it.
const READ_BUDGET: Duration = Duration::from_secs(2);
/// How long a look waits for a store that another program has locked.
pub(super) const LOCKED: Duration = Duration::from_secs(2);
// Bound each detector independently since bytes, time and ratios are different scales.
const MAX_PER_CODE: usize = 4;
// Small fluctuations between runs should not repeat the terminal warning.
const GROWTH_PERCENT: u64 = 10;
/// How many commands since the last look are counted at most.
const MOST_SINCE: u32 = 500;
/// No command takes longer than this, so one that started before it has ended too.
const LONGEST_MS: i64 = 24 * 60 * 60 * 1_000;

/// The run or gate that ended last in a project, of those since the last look that measured a
/// check.
pub(super) struct Newest {
    pub(super) command: String,
    short_id: Option<String>,
    pub(super) worktree: PathBuf,
    pub(super) ended_ms: u64,
    /// How many ended since the last look, this one with them.
    runs: u32,
}

impl Newest {
    /// `None` when no run or gate ended after `since_ms`, so that look still holds.
    pub(super) fn find(
        reader: &Reader,
        project: &str,
        since_ms: u64,
    ) -> fastgate_diag::Result<Option<Self>> {
        if reader.schema().written < COMMANDS_SCHEMA {
            return Ok(None);
        }
        Self::read(reader, project, since_ms).map_err(read_error)
    }

    fn read(reader: &Reader, project: &str, since_ms: u64) -> rusqlite::Result<Option<Self>> {
        let sql = format!(
            "SELECT c.worktree, c.started_ms + c.whole_ns / 1000000, c.id, {}
             FROM command_run c
             WHERE c.project = ?1 AND c.started_ms > ?2 - {LONGEST_MS}
               AND c.started_ms + c.whole_ns / 1000000 > ?2 AND c.command IN ('run', 'gate')
               AND EXISTS (SELECT 1 FROM command_target t WHERE t.command_id = c.id
                 AND t.wall_ns > 0 AND t.status IN ('passed', 'failed'))
             ORDER BY c.started_ms DESC LIMIT {MOST_SINCE}",
            shown_columns("c", reader.schema().written)
        );
        let since = i64::try_from(since_ms).unwrap_or(i64::MAX);
        let mut statement = reader.connection().prepare(&sql)?;
        let ended = statement.query_map(params![project, since], |row| {
            Ok(Self {
                worktree: PathBuf::from(row.get::<_, String>(0)?),
                ended_ms: u64::try_from(row.get::<_, i64>(1)?).unwrap_or(0),
                command: row.get(2)?,
                short_id: shown(row, 3)?,
                runs: 1,
            })
        })?;
        let ended = ended.collect::<rusqlite::Result<Vec<_>>>()?;
        let runs = u32::try_from(ended.len()).unwrap_or(u32::MAX);
        let newest = ended.into_iter().max_by_key(|one| one.ended_ms);
        Ok(newest.map(|newest| Self { runs, ..newest }))
    }

    /// What the kept history says after it. `configured` is `None` when nobody knows the project's
    /// config, and what only the config tells then stays as the last look found it. `None` when the
    /// history cannot be read in time, which leaves that look alone.
    pub(super) fn look(
        &self,
        home: &Path,
        saved: &Saved,
        configured: Option<Configured>,
    ) -> Option<Snapshot> {
        let project = ProjectId::explicit(&saved.project).ok()?;
        let deadline = Instant::now() + READ_BUDGET;
        let mut data = source::history(home, &project, &saved.observations, deadline).ok()?;
        let last = &saved.snapshot.suggestions;
        let kept = last
            .iter()
            .filter(|found| configured.is_none() && detect::needs_config(&found.code));
        let kept: Vec<Insight> = kept.cloned().collect();
        if let Some(configured) = configured {
            source::configure(&mut data.targets, configured);
        }
        let mut suggestions = suggestions(&data);
        suggestions.extend(kept);
        Some(Snapshot {
            read_at_ms: self.ended_ms,
            new_or_worse: notices(&suggestions, last),
            suggestions,
        })
    }

    /// How the history of the suggestions names this look.
    pub(super) fn refresh(&self) -> track::Refresh {
        track::Refresh {
            at_ms: self.ended_ms,
            by: ShownBy {
                command: self.command.clone(),
                fastgate: fastgate_base::version::running()
                    .unwrap_or("unknown")
                    .to_owned(),
                short_id: self.short_id.clone(),
            },
            runs: self.runs,
        }
    }
}

/// Looks for the suggestions of `project` when that is due, keeps them and moves their history.
/// `None` when it was not due, or when something was in the way, which leaves the last look alone.
pub(super) fn refresh(
    home: &Home,
    project: &ProjectId,
    configured: Configured,
) -> Option<Snapshot> {
    let saved = known(home.root(), project)?;
    let reader = open_reader_within(home.root(), LOCKED).ok()??;
    let since = saved.snapshot.read_at_ms;
    let newest = Newest::find(&reader, project.as_str(), since).ok()??;
    drop(reader);
    let snapshot = newest.look(home.root(), &saved, Some(configured))?;
    // No run waits to leave its numbers while the history is read.
    let mut held = Held::take(home, project)?;
    if held.saved.snapshot.read_at_ms >= newest.ended_ms {
        // Another command looked meanwhile and counted these runs.
        return None;
    }
    let found = &snapshot.suggestions;
    Store::open(home)
        .ok()?
        .batch(|tx| track::observed(tx, project.as_str(), found, &newest.refresh()))
        .ok()?;
    held.saved.snapshot = snapshot.clone();
    held.write().then_some(snapshot)
}

fn suggestions(input: &Input) -> Vec<Insight> {
    let mut groups = BTreeMap::<String, Vec<Insight>>::new();
    for finding in detect::detect(input) {
        groups
            .entry(finding.code.clone())
            .or_default()
            .push(finding);
    }
    let first = groups.remove("FG6917");
    first
        .into_iter()
        .chain(groups.into_values())
        .flat_map(|mut group| {
            group.sort_by_key(|finding| Reverse(finding.strength));
            group.truncate(MAX_PER_CODE);
            group
        })
        .collect()
}

fn notices(current: &[Insight], previous: &[Insight]) -> Vec<Insight> {
    current
        .iter()
        .filter(|finding| {
            previous
                .iter()
                .find(|old| old.identity() == finding.identity())
                .is_none_or(|old| worsened(old.strength, finding.strength))
        })
        .cloned()
        .collect()
}

fn worsened(old: u64, new: u64) -> bool {
    let change = new.saturating_sub(old);
    change > 0 && u128::from(change) * 100 >= u128::from(old) * u128::from(GROWTH_PERCENT)
}

#[cfg(test)]
mod tests;
