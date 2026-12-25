//! The store's finished runs and target times. A live view needs only each target's usual time and
//! where the newest runs worked; a one-shot document also lists the runs, the times and each
//! project's numbers.

mod cases;
mod projects;

pub(crate) use cases::read_cases;
pub(crate) use projects::analytics;

use super::count;
use crate::doc::{CaseFailure, History, ProjectStats, RunResult, TargetResult, TargetTimes};
use fastgate_analytics::Reader;
use fastgate_analytics::timings::{
    RecentRun, Stats, all_target_stats, recent_runs, recent_worktrees,
};
use fastgate_base::time::millis;

/// How many finished runs the history shows.
const RUNS: usize = 100;

/// What the light read of the store gives.
pub(crate) struct Read {
    /// Every target with a full run, slowest newest time first.
    pub targets: Vec<TargetTimes>,
    /// The worktree and the project of each of the newest runs, newest first.
    pub worktrees: Vec<(String, String)>,
    /// What only a one-shot document lists.
    pub listed: Option<Runs>,
    pub read_at_ms: u64,
}

/// The newest finished runs, and what each project's runs add up to.
pub(crate) struct Runs {
    pub history: History,
    /// From the store alone; the share and the disk join it later.
    pub projects: Vec<ProjectStats>,
}

/// Reads the targets' times and the newest runs: `whole` for all that a one-shot document lists.
/// Every query runs in one snapshot of the store, so History, Timings and Analytics agree.
pub(crate) fn read(reader: &Reader, now_ms: u64, whole: bool) -> fastgate_diag::Result<Read> {
    reader.in_one_snapshot(|reader| read_now(reader, now_ms, whole))
}

fn read_now(reader: &Reader, now_ms: u64, whole: bool) -> fastgate_diag::Result<Read> {
    let (worktrees, listed) = if whole {
        let recent = recent_runs(reader, RUNS)?;
        let place = |r: &RecentRun| (r.worktree.clone(), r.project.clone());
        let worktrees = recent.iter().map(place).collect();
        (worktrees, Some(runs(&recent, now_ms)))
    } else {
        (recent_worktrees(reader, RUNS)?, None)
    };
    Ok(Read {
        targets: target_times(&all_target_stats(reader)?),
        worktrees,
        listed,
        read_at_ms: now_ms,
    })
}

fn runs(recent: &[RecentRun], now_ms: u64) -> Runs {
    Runs {
        projects: projects::stats(recent),
        history: History {
            runs: recent.iter().map(run_result).collect(),
            read_at_ms: now_ms,
        },
    }
}

fn run_result(r: &RecentRun) -> RunResult {
    RunResult {
        id: r.id.clone(),
        project: r.project.clone(),
        worktree: r.worktree.clone(),
        started_ms: r.started_ms,
        commit: r.commit.clone(),
        filter: r.filter.clone(),
        fastgate: r.fastgate.clone(),
        targets: r
            .targets
            .iter()
            .map(|t| TargetResult {
                target: t.target.clone(),
                status: t.status.clone(),
                complete: t.complete,
                wall_ms: millis(t.wall),
                peak_bytes: t.peak_bytes,
                log: t.log.clone(),
            })
            .collect(),
        failures: r
            .failures
            .iter()
            .map(|f| CaseFailure {
                target: f.target.clone(),
                case_id: f.case_id.clone(),
                attempt: f.attempt,
                duration_ms: f.duration.map(millis),
            })
            .collect(),
    }
}

fn target_times(targets: &[(String, String, Stats)]) -> Vec<TargetTimes> {
    let mut targets: Vec<TargetTimes> = targets
        .iter()
        .map(|(project, target, s)| TargetTimes {
            project: project.clone(),
            target: target.clone(),
            runs: count(s.runs),
            last_ms: ms(s.last_ms),
            previous_ms: s.previous_ms.map(ms),
            p50_ms: ms(s.p50_ms),
            p95_ms: ms(s.p95_ms),
        })
        .collect();
    targets.sort_by_key(|t| std::cmp::Reverse(t.last_ms));
    targets
}

fn ms(value: f64) -> u64 {
    value.max(0.0).round() as u64
}
