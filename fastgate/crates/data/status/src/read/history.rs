//! The store's history, timings and per-project analytics. The light read takes the newest runs
//! and every target's times; the case lists are a separate read, because they walk every case
//! row the store keeps.

use super::count;
use crate::doc::{
    Analytics, Builds, CaseFailure, CaseLists, CaseTimes, History, Part, ProjectStats, RunResult,
    Share, ShareRow, TargetResult, TargetTimes,
};
use fastgate_analytics::Reader;
use fastgate_analytics::timings::{CaseStats, KnownFailures, RecentRun, Stats};
use fastgate_base::time::millis;
use std::collections::{BTreeMap, BTreeSet};

/// How many finished runs the history shows.
pub const RUNS: usize = 100;
/// How many cases each case list keeps.
pub(crate) const CASES: usize = 25;
/// How many of its own slowest cases every target has in the list, also when the machine's
/// slowest are all in other targets.
const OF_TARGET: usize = 7;

/// What the light read of the store gives.
pub(crate) struct Read {
    pub history: History,
    /// Every target with a full run, slowest newest time first.
    pub targets: Vec<TargetTimes>,
    /// Per project, from the store alone; the share and the disk join it later.
    pub projects: Vec<ProjectStats>,
}

/// Reads the newest runs, the targets' times and the cache hits. Every query runs in one
/// snapshot of the store, so History, Timings and Analytics agree. `known` keeps the failed cases
/// of runs read before, so a later read looks only at new runs' cases.
pub(crate) fn read(
    reader: &Reader,
    now_ms: u64,
    known: &mut KnownFailures,
) -> fastgate_diag::Result<Read> {
    reader.in_one_snapshot(|reader| read_now(reader, now_ms, known))
}

fn read_now(
    reader: &Reader,
    now_ms: u64,
    known: &mut KnownFailures,
) -> fastgate_diag::Result<Read> {
    let recent = fastgate_analytics::timings::recent_runs_known(reader, RUNS, known)?;
    let targets = fastgate_analytics::timings::all_target_stats(reader)?;
    let hits = reader.cache_hits()?;
    Ok(Read {
        projects: project_stats(&recent, hits.as_ref()),
        history: History {
            runs: recent.iter().map(run_result).collect(),
            read_at_ms: now_ms,
        },
        targets: target_times(&targets),
    })
}

/// The slowest cases and the ones getting slower, across every project, in one pass over the
/// store's case rows.
pub(crate) fn read_cases(reader: &Reader, now_ms: u64) -> fastgate_diag::Result<CaseLists> {
    let cases = fastgate_analytics::timings::all_case_stats(reader)?
        .iter()
        .map(|(project, case)| case_times(project, case))
        .collect();
    Ok(case_lists(cases, now_ms))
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

fn case_lists(mut cases: Vec<CaseTimes>, now_ms: u64) -> CaseLists {
    cases.sort_by_key(|c| std::cmp::Reverse(c.last_ms));
    let slowest = slowest(&cases);
    // Growth against the median, for cases with at least three runs, so one noisy run of a new
    // case does not lead the list.
    let growth = |c: &CaseTimes| c.last_ms as f64 / c.p50_ms.max(1) as f64;
    cases.retain(|c| c.runs >= 3 && c.last_ms > c.p50_ms);
    cases.sort_by(|a, b| growth(b).total_cmp(&growth(a)));
    cases.truncate(CASES);
    CaseLists {
        slowest,
        slowing: cases,
        read_at_ms: now_ms,
    }
}

/// The slowest of the machine and the slowest of each target, as one list. `cases` come slowest
/// first.
fn slowest(cases: &[CaseTimes]) -> Vec<CaseTimes> {
    let mut of_target: BTreeMap<(&str, &str), usize> = BTreeMap::new();
    let kept = cases.iter().enumerate().filter(|(at, c)| {
        let before = of_target.entry((&c.project, &c.target)).or_default();
        *before += 1;
        *at < CASES || *before <= OF_TARGET
    });
    kept.map(|(_, c)| c.clone()).collect()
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
            let hit = hits.and_then(|h| h.get(project).copied());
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
                charged_runs: 0,
                counted_in: Vec::new(),
            }
        })
        .collect()
}

/// The analytics with the share and the build disk joined in.
pub(crate) fn analytics(
    mut projects: Vec<ProjectStats>,
    share: &Part<Share>,
    builds: Part<Builds>,
    read_at_ms: u64,
) -> Analytics {
    if let Some(share) = share.read() {
        for row in &share.projects {
            match projects.iter_mut().find(|p| p.project == row.project) {
                Some(p) => live_use(p, row),
                None => projects.push(live_only(row)),
            }
        }
        // A project with no run now uses nothing; one whose runs could not be measured stays
        // unknown, set above. An unreadable lease could be any project's, so then none is zero.
        for p in &mut projects {
            if share.unreadable_leases == 0
                && !share.projects.iter().any(|row| row.project == p.project)
            {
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

/// A project's use now, as its share row says it.
fn live_use(p: &mut ProjectStats, row: &ShareRow) {
    p.cpu_threads = row.cpu_threads;
    p.memory = row.memory;
    p.charged_runs = row.charged_runs;
    p.counted_in.clone_from(&row.counted_in);
}

/// A project with live runs and none in the store's newest runs.
fn live_only(row: &ShareRow) -> ProjectStats {
    let mut p = ProjectStats {
        project: row.project.clone(),
        runs: 0,
        passed: 0,
        failed: 0,
        run_ms: Vec::new(),
        median_run_ms: None,
        cache_hits: None,
        saved_ms: None,
        cpu_threads: None,
        memory: None,
        charged_runs: 0,
        counted_in: Vec::new(),
    };
    live_use(&mut p, row);
    p
}

fn median(values: &[u64]) -> Option<u64> {
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    sorted.get(sorted.len().checked_sub(1)? / 2).copied()
}

fn ms(value: f64) -> u64 {
    value.max(0.0).round() as u64
}

#[cfg(test)]
mod tests {
    use super::*;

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
            charged_runs: 0,
            counted_in: Vec::new(),
        }
    }

    fn timed(project: &str, target: &str, last_ms: u64) -> CaseTimes {
        CaseTimes {
            project: project.into(),
            target: target.into(),
            case_id: format!("case {last_ms}"),
            runs: 3,
            last_ms,
            previous_ms: None,
            p50_ms: last_ms,
            p95_ms: last_ms,
            last_status: "passed".into(),
        }
    }

    #[test]
    fn a_fast_target_has_its_own_slowest_cases_beside_those_of_the_machine() {
        // Thirty slow cases in one target, ten fast ones in the target of the same name in
        // another project, and two in a small one.
        let mut cases: Vec<CaseTimes> = (0..30).map(|n| timed("p", "t", 9_000 + n)).collect();
        cases.extend((0..10).map(|n| timed("q", "t", 100 + n)));
        cases.extend([timed("q", "small", 5), timed("q", "small", 7)]);
        let list = case_lists(cases, 1).slowest;
        assert!(list.is_sorted_by_key(|c| std::cmp::Reverse(c.last_ms)));
        let of = |project: &str, target: &str| -> Vec<u64> {
            let mine = list
                .iter()
                .filter(|c| c.project == project && c.target == target);
            mine.map(|c| c.last_ms).collect()
        };
        assert_eq!(of("p", "t").len(), CASES, "its own are among the machine's");
        assert_eq!(of("q", "t"), [109, 108, 107, 106, 105, 104, 103]);
        assert_eq!(of("q", "small"), [7, 5], "all it has");
        // With many targets the list grows by a few for each, and by no more.
        let targets = 300;
        let names = (0..targets).flat_map(|n| (0..20).map(move |at| (n, at)));
        let mut many: Vec<CaseTimes> = names
            .map(|(n, at)| timed("p", &format!("t{n}"), 1_000 + n * 20 + at))
            .collect();
        many.reverse();
        let length = case_lists(many, 1).slowest.len();
        assert!((300 * OF_TARGET..=CASES + 300 * OF_TARGET).contains(&length));
    }

    fn row(project: &str, cpu: Option<f64>, memory: Option<u64>) -> ShareRow {
        ShareRow {
            project: project.into(),
            runs: 1,
            charged_runs: 1,
            threads_granted: 2,
            memory_granted: 1 << 30,
            cpu_threads: cpu,
            memory,
            counted_in: Vec::new(),
        }
    }

    fn share(projects: Vec<ShareRow>) -> Part<Share> {
        share_with(projects, 0)
    }

    fn share_with(projects: Vec<ShareRow>, unreadable_leases: u32) -> Part<Share> {
        Part::Read(Share {
            clock: crate::doc::Clock {
                read_at_ms: 0,
                every_ms: 1_000,
            },
            runs: 2,
            unmeasured: 1 + unreadable_leases,
            unreadable_leases,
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
    fn a_project_whose_runs_all_run_inside_another_projects_run_says_so_as_its_share_does() {
        let mut nested = row("b", None, None);
        (nested.charged_runs, nested.counted_in) = (0, vec!["a".into()]);
        let mut both = row("c", None, None);
        both.counted_in = vec!["a".into()];
        let a = analytics(
            vec![stored("b")],
            &share(vec![row("a", Some(1.5), Some(64)), nested, both]),
            builds(),
            7,
        );
        let get = |name: &str| a.projects.iter().find(|p| p.project == name).expect(name);
        let b = get("b");
        assert_eq!((b.runs, b.cpu_threads, b.memory), (3, None, None));
        assert_eq!(
            (b.charged_runs, b.counted_in.as_slice()),
            (0, &["a".to_owned()][..])
        );
        let c = get("c");
        assert_eq!(
            (c.charged_runs, c.counted_in.as_slice()),
            (1, &["a".to_owned()][..])
        );
        assert_eq!((get("a").charged_runs, get("a").counted_in.len()), (1, 0));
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

    #[test]
    fn while_a_lease_cannot_be_read_no_project_reads_as_idle() {
        let a = analytics(
            vec![stored("a"), stored("c")],
            &share_with(vec![row("a", None, None)], 1),
            builds(),
            7,
        );
        for p in &a.projects {
            assert_eq!((p.cpu_threads, p.memory), (None, None), "{}", p.project);
        }
    }
}
