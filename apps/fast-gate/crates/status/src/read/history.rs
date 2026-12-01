//! The store's history, timings and per-project analytics, read in one pass over the store.

use crate::doc::{
    Analytics, Builds, CaseFailure, CaseTimes, History, Part, ProjectStats, RunResult, Share,
    TargetResult, TargetTimes, Timings,
};
use fast_gate_home::Reader;
use fast_gate_timings::{CaseStats, RecentRun, Stats};
use std::collections::{BTreeMap, BTreeSet};

/// How many finished runs the history shows.
pub const RUNS: usize = 100;
/// How many cases each case list keeps.
pub const CASES: usize = 25;

/// What one read of the store gives.
pub struct Read {
    pub history: History,
    pub timings: Timings,
    /// Per project, from the store alone; the share and the disk join it later.
    pub projects: Vec<ProjectStats>,
}

/// Reads everything the views show from the store. `None` reader means no store yet.
pub fn read(reader: &Reader, now_ms: u64) -> fast_gate_diag::Result<Read> {
    let recent = fast_gate_timings::recent_runs(reader, RUNS)?;
    let targets = fast_gate_timings::all_target_stats(reader)?;
    let projects: BTreeSet<&str> = targets.iter().map(|(p, ..)| p.as_str()).collect();
    let mut cases = Vec::new();
    for project in &projects {
        for case in fast_gate_timings::case_stats(reader, project, None)? {
            cases.push(case_times(project, &case));
        }
    }
    let hits = reader.cache_hits()?;
    Ok(Read {
        projects: project_stats(&recent, hits.as_ref()),
        history: History {
            runs: recent.iter().map(run_result).collect(),
            read_at_ms: now_ms,
        },
        timings: timings(&targets, cases, now_ms),
    })
}

fn run_result(r: &RecentRun) -> RunResult {
    RunResult {
        id: r.id.clone(),
        project: r.project.clone(),
        worktree: r.worktree.clone(),
        started_ms: r.started_ms,
        commit: r.commit.clone(),
        filter: r.filter.clone(),
        fast_gate: r.fast_gate.clone(),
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

fn timings(targets: &[(String, String, Stats)], mut cases: Vec<CaseTimes>, now_ms: u64) -> Timings {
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
    cases.sort_by_key(|c| std::cmp::Reverse(c.last_ms));
    let slowest: Vec<CaseTimes> = cases.iter().take(CASES).cloned().collect();
    // Growth against the median, for cases with at least three runs, so one noisy run of a new
    // case does not lead the list.
    let growth = |c: &CaseTimes| c.last_ms as f64 / c.p50_ms.max(1) as f64;
    cases.retain(|c| c.runs >= 3 && c.last_ms > c.p50_ms);
    cases.sort_by(|a, b| growth(b).total_cmp(&growth(a)));
    cases.truncate(CASES);
    Timings {
        targets,
        slowest_cases: slowest,
        slowing_cases: cases,
        read_at_ms: now_ms,
    }
}

fn case_times(project: &str, c: &CaseStats) -> CaseTimes {
    CaseTimes {
        project: project.to_owned(),
        target: c.target.clone(),
        case_id: if c.whole {
            "(the whole command)".to_owned()
        } else {
            c.case_id.clone()
        },
        runs: count(c.stats.runs),
        last_ms: ms(c.stats.last_ms),
        previous_ms: c.stats.previous_ms.map(ms),
        p50_ms: ms(c.stats.p50_ms),
        p95_ms: ms(c.stats.p95_ms),
        last_status: c.last_status.clone(),
    }
}

/// Per project: its kept runs, how they ended, their times, and its cache hits.
fn project_stats(
    recent: &[RecentRun],
    hits: Option<&BTreeMap<String, (u64, u64)>>,
) -> Vec<ProjectStats> {
    let mut by: BTreeMap<&str, Vec<&RecentRun>> = BTreeMap::new();
    for r in recent {
        by.entry(&r.project).or_default().push(r);
    }
    let mut names: BTreeSet<&str> = by.keys().copied().collect();
    names.extend(hits.into_iter().flat_map(|h| h.keys().map(String::as_str)));
    names
        .into_iter()
        .map(|project| {
            let runs = by.get(project).map(Vec::as_slice).unwrap_or_default();
            let failed = runs
                .iter()
                .filter(|r| r.targets.iter().any(|t| t.status == "failed"))
                .count();
            let passed = runs
                .iter()
                .filter(|r| !r.targets.is_empty() && r.targets.iter().all(|t| t.status == "passed"))
                .count();
            let run_ms: Vec<u64> = runs
                .iter()
                .rev()
                .map(|r| r.targets.iter().map(|t| millis(t.wall)).sum())
                .collect();
            let hit = hits.map(|h| h.get(project).copied().unwrap_or((0, 0)));
            ProjectStats {
                project: project.to_owned(),
                runs: count(runs.len()),
                passed: count(passed),
                failed: count(failed),
                median_run_ms: median(&run_ms),
                run_ms,
                cache_hits: hit.map(|(n, _)| n),
                saved_ms: hit.map(|(_, ms)| ms),
                cpu_threads: None,
                memory: None,
            }
        })
        .collect()
}

/// The analytics with the share and the build disk joined in.
pub fn analytics(
    mut projects: Vec<ProjectStats>,
    share: &Part<Share>,
    builds: Part<Builds>,
    read_at_ms: u64,
) -> Analytics {
    if let Some(share) = share.read() {
        for row in &share.projects {
            match projects.iter_mut().find(|p| p.project == row.project) {
                Some(p) => {
                    p.cpu_threads = row.cpu_threads;
                    p.memory = row.memory;
                }
                None => projects.push(ProjectStats {
                    project: row.project.clone(),
                    runs: 0,
                    passed: 0,
                    failed: 0,
                    run_ms: Vec::new(),
                    median_run_ms: None,
                    cache_hits: None,
                    saved_ms: None,
                    cpu_threads: row.cpu_threads,
                    memory: row.memory,
                }),
            }
        }
        // A project with no run now uses nothing; one whose runs could not be measured stays
        // unknown, set above.
        for p in &mut projects {
            if !share.projects.iter().any(|row| row.project == p.project) {
                p.cpu_threads = Some(0.0);
                p.memory = Some(0);
            }
        }
    }
    Analytics {
        projects,
        builds,
        read_at_ms,
    }
}

fn median(values: &[u64]) -> Option<u64> {
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    sorted.get(sorted.len().checked_sub(1)? / 2).copied()
}

fn millis(d: std::time::Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

fn ms(value: f64) -> u64 {
    value.max(0.0).round() as u64
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::ShareRow;

    fn stored(project: &str) -> ProjectStats {
        ProjectStats {
            project: project.into(),
            runs: 3,
            passed: 3,
            failed: 0,
            run_ms: vec![10, 20, 30],
            median_run_ms: Some(20),
            cache_hits: None,
            saved_ms: None,
            cpu_threads: None,
            memory: None,
        }
    }

    fn row(project: &str, cpu: Option<f64>, memory: Option<u64>) -> ShareRow {
        ShareRow {
            project: project.into(),
            runs: 1,
            threads_granted: 2,
            memory_granted: 1 << 30,
            cpu_threads: cpu,
            memory,
        }
    }

    fn share(projects: Vec<ShareRow>) -> Part<Share> {
        Part::Read(Share {
            runs: 2,
            unmeasured: 1,
            threads_granted: 4,
            memory_granted: 2 << 30,
            cpu_threads: None,
            memory: None,
            cpu_threads_measured: 1.5,
            memory_measured: 64,
            projects,
        })
    }

    fn builds() -> Part<Builds> {
        Part::None {
            why: "not measured".into(),
        }
    }

    #[test]
    fn a_project_with_no_live_run_uses_nothing_and_an_unmeasured_one_stays_unknown() {
        let a = analytics(
            vec![stored("a"), stored("c")],
            &share(vec![row("a", Some(1.5), Some(64)), row("b", None, None)]),
            builds(),
            7,
        );
        let get = |name: &str| a.projects.iter().find(|p| p.project == name).expect(name);
        assert_eq!(
            (get("a").cpu_threads, get("a").memory),
            (Some(1.5), Some(64))
        );
        assert_eq!(
            (get("b").cpu_threads, get("b").memory, get("b").runs),
            (None, None, 0)
        );
        assert_eq!(
            (get("c").cpu_threads, get("c").memory),
            (Some(0.0), Some(0))
        );
    }

    #[test]
    fn when_the_share_cannot_be_read_no_project_reads_as_idle() {
        let unknown = Part::Unknown {
            why: "the queue could not be read".into(),
        };
        let a = analytics(vec![stored("a")], &unknown, builds(), 7);
        assert_eq!(
            (a.projects[0].cpu_threads, a.projects[0].memory),
            (None, None)
        );
    }
}
