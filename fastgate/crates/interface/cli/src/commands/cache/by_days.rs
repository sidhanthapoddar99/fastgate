//! What goes by its age, as the global settings say: the history after `history-days`, and what a
//! later run would only make again after `cache-days`. The look of the day clears it, and `fastgate
//! projects` says beforehand what that will take of each project.

use super::daily;
use super::old_builds::{Builds, automatic, rest};
use fastgate_analytics::{Store, commands, timings};
use fastgate_base::format;
use fastgate_base::fs::upkeep::{DAY_MS, How, Look, Rule};
use fastgate_base::time::now_ms;
use fastgate_cache::ordinary::MAX_AGE;
use fastgate_projects::{Project, unused_graphs};
use fastgate_store::{Area, Home, ProjectId, logs};
use fastgate_workspace::config::keys::global::{CACHE_DAYS, RetentionSection};
use serde::Serialize;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

/// A pass that is kept for longer than it can answer only takes room, and the reason that the setting
/// gives for its end would be wrong.
const _: () = assert!(*CACHE_DAYS.end() as u64 * DAY_MS / 1000 == MAX_AGE.as_secs());

/// How long a pass, a log, a run graph and a build folder stay that nobody uses.
pub(super) fn kept(set: &RetentionSection) -> Duration {
    Duration::from_millis(DAY_MS) * set.cache_days
}

fn now() -> i64 {
    i64::try_from(now_ms()).unwrap_or(i64::MAX)
}

/// Clears the old passes, logs and days of the history, until the time is up, and says whether that
/// came to its end. What goes wrong is for another day.
pub(super) fn clear(
    home: &Home,
    set: &RetentionSection,
    until: Instant,
    said: &mut Vec<String>,
) -> bool {
    let of_logs = logs::clear(&home.path(Area::Logs), kept(set), until).unwrap_or_default();
    let bytes = of_logs.bytes;
    let unfinished = of_logs.unfinished;
    if bytes > 0 {
        let (bytes, days, rest) = (format::bytes(bytes), set.cache_days, rest(unfinished));
        said.push(format!(
            "removed {bytes} of logs older than {days} days{rest}"
        ));
    }
    let history = history(home, set.history_days, until);
    // Whoever writes into the store goes first, for as long as this look has time.
    let of_history = history.unwrap_or_else(|_| commands::Cleared {
        unfinished: Instant::now() >= until,
        ..commands::Cleared::default()
    });
    if of_history.days > 0 {
        let days = match of_history.days {
            1 => "oldest day".to_owned(),
            count => format!("{count} oldest days"),
        };
        let (kept, rest) = (set.history_days, rest(of_history.unfinished));
        said.push(format!(
            "removed the {days} of the history, which keeps {kept}{rest}"
        ));
    }
    !unfinished && !of_history.unfinished
}

fn history(home: &Home, days: u32, until: Instant) -> fastgate_diag::Result<commands::Cleared> {
    let left = until.saturating_duration_since(Instant::now());
    if left.is_zero() || !home.path(Area::Store).exists() {
        return Ok(commands::Cleared {
            unfinished: left.is_zero(),
            ..commands::Cleared::default()
        });
    }
    let mut store = Store::open_brief(home, left)?;
    commands::clear(&mut store, days, now(), until)
}

/// What the next look takes of a project, in bytes but for the runs. A part that could not be
/// measured is unknown, never zero.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub(crate) struct Next {
    /// Commands in the history.
    pub(crate) runs: Option<u64>,
    pub(crate) logs: Option<u64>,
    pub(crate) passes: Option<u64>,
    pub(crate) builds: Option<u64>,
    pub(crate) graph: Option<u64>,
}

impl Next {
    /// The bytes of all parts, `None` when one is unknown.
    pub(crate) fn bytes(&self) -> Option<u64> {
        let mut parts = [self.logs, self.passes, self.builds, self.graph].into_iter();
        parts.try_fold(0u64, |sum, part| Some(sum.saturating_add(part?)))
    }
}

/// What the next looks take. One look may not have the time for all of it, and then the next goes on.
pub(crate) struct Preview<'a> {
    home: &'a Home,
    set: RetentionSection,
    /// The commands of each project that go.
    runs: Option<BTreeMap<String, u64>>,
    builds: Look,
    manual: Option<Look>,
    pub(crate) last_cleanup_ms: Option<u64>,
}

impl<'a> Preview<'a> {
    /// `None` when the global settings cannot be read, because then nothing is cleared.
    pub(crate) fn of(home: &'a Home) -> Option<Self> {
        let set = fastgate_workspace::config::load_global(home.root()).ok()?;
        Some(Self::with(home, set.global.retention, false))
    }

    pub(crate) fn with(home: &'a Home, set: RetentionSection, pressure: bool) -> Self {
        let (last_cleanup_ms, notes) = daily::last_look(home);
        let runs = timings::open_reader(home).and_then(|reader| {
            let runs = reader.map(|it| commands::would_clear(&it, set.history_days, now()));
            Ok(runs.transpose()?.unwrap_or_default())
        });
        let cache = home.path(Area::Cache);
        let look = (now_ms(), kept(&set));
        Self {
            home,
            last_cleanup_ms,
            runs: runs.ok(),
            manual: pressure.then(|| Look::new(&cache, How::Preview, notes.clone(), look)),
            builds: Look::new(&cache, How::Preview, notes, look).at_once(),
            set,
        }
    }

    /// The manual command includes idle lanes even if today's automatic cleanup
    /// would leave them. Only offer it when a scoped preview found bytes.
    pub(crate) fn can_prune(&mut self, name: &str) -> bool {
        let Some(look) = &mut self.manual else {
            return false;
        };
        let Ok(id) = ProjectId::explicit(name) else {
            return false;
        };
        let Ok(rows) = fastgate_cache::maintenance::prune(
            self.home,
            Some(&id),
            super::policy(&self.set),
            false,
        ) else {
            return false;
        };
        let Some(row) = rows.get(name) else {
            return false;
        };
        if row.bytes > 0 {
            return true;
        }
        let cache = self.home.path(Area::Cache).join(id.folder_name());
        let gone = Builds::at(&cache).clean(&super::inspect::ANY, look);
        gone.shared.is_some_and(|s| s.bytes > 0)
            || [gone.lanes, gone.cmake, gone.lint]
                .into_iter()
                .any(|g| g.of_parts > 0 || g.folders.iter().any(|f| f.bytes > 0))
    }

    /// What goes of `project`, whose size was measured.
    pub(crate) fn next(&mut self, project: &Project) -> Next {
        let Ok(id) = ProjectId::explicit(&project.project) else {
            return Next::default();
        };
        if project.goes() {
            let bytes = project.bytes.unwrap_or_default();
            return Next {
                runs: Some(project.runs),
                logs: bytes.logs,
                passes: bytes.passes,
                builds: bytes.builds,
                graph: bytes.graph,
            };
        }
        let kept = kept(&self.set);
        let runs = self.runs.as_ref();
        let logs = self.home.path(Area::Logs).join(id.folder_name());
        Next {
            runs: runs.map(|it| it.get(&project.project).copied().unwrap_or_default()),
            logs: logs::older(&logs, kept).ok(),
            passes: Some(0),
            builds: Some(self.builds(&id)),
            graph: unused_graphs(self.home, &id, kept),
        }
    }

    fn builds(&mut self, project: &ProjectId) -> u64 {
        if automatic(&self.set).is_none() {
            return 0;
        }
        let cache = self.home.path(Area::Cache).join(project.folder_name());
        let gone = Builds::at(&cache).clean(&Rule::OWNED, &mut self.builds);
        let folders = [gone.lanes, gone.cmake, gone.lint].into_iter();
        let bytes = folders.flat_map(|it| it.folders).map(|folder| folder.bytes);
        bytes.sum::<u64>() + gone.shared.map_or(0, |shared| shared.bytes)
    }
}
