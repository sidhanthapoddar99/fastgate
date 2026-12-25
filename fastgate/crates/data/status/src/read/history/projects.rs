//! The numbers of each project: what its newest runs add up to, and what it uses now.

use crate::doc::{Analytics, Builds, Part, ProjectStats, Share, ShareRow, Shared};
use crate::outcome;
use crate::read::count;
use fastgate_analytics::timings::RecentRun;
use fastgate_base::time::millis;
use std::collections::BTreeMap;

/// Per project: its kept runs, how they ended and their times.
pub(super) fn stats(recent: &[RecentRun]) -> Vec<ProjectStats> {
    let mut by: BTreeMap<&str, Vec<&RecentRun>> = BTreeMap::new();
    for r in recent {
        by.entry(&r.project).or_default().push(r);
    }
    by.into_iter()
        .map(|(project, runs)| {
            let failed = runs
                .iter()
                .filter(|r| r.targets.iter().any(|t| t.status == outcome::FAILED))
                .count();
            let passed = runs
                .iter()
                .filter(|r| {
                    !r.targets.is_empty() && r.targets.iter().all(|t| t.status == outcome::PASSED)
                })
                .count();
            let run_ms: Vec<u64> = runs
                .iter()
                .rev()
                .map(|r| r.targets.iter().map(|t| millis(t.wall)).sum())
                .collect();
            ProjectStats {
                project: project.to_owned(),
                runs: count(runs.len()),
                passed: count(passed),
                failed: count(failed),
                median_run_ms: median(&run_ms),
                run_ms,
                cpu_threads: None,
                memory: None,
                charged_runs: 0,
                counted_in: Vec::new(),
            }
        })
        .collect()
}

/// The analytics with the share and the build disk joined in. `projects` is `None` when the
/// document lists none.
pub(crate) fn analytics(
    projects: Option<Vec<ProjectStats>>,
    share: &Part<Share>,
    builds: Part<Shared<Builds>>,
    read_at_ms: u64,
) -> Analytics {
    Analytics {
        projects: projects.map(|stored| with_use(stored, share.read())),
        builds,
        read_at_ms,
    }
}

/// The projects with what each uses now, and those that have only live runs.
fn with_use(mut projects: Vec<ProjectStats>, share: Option<&Share>) -> Vec<ProjectStats> {
    let Some(share) = share else {
        return projects;
    };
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
    projects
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
            cpu_threads: None,
            memory: None,
            charged_runs: 0,
            counted_in: Vec::new(),
        }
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

    fn joined(stored: Vec<ProjectStats>, share: &Part<Share>) -> Vec<ProjectStats> {
        let builds = Part::None {
            why: "not measured".into(),
        };
        let analytics = analytics(Some(stored), share, builds, 7);
        analytics.projects.expect("a one-shot document lists them")
    }

    #[test]
    fn a_project_whose_runs_all_run_inside_another_projects_run_says_so_as_its_share_does() {
        let mut nested = row("b", None, None);
        (nested.charged_runs, nested.counted_in) = (0, vec!["a".into()]);
        let mut both = row("c", None, None);
        both.counted_in = vec!["a".into()];
        let projects = joined(
            vec![stored("b")],
            &share(vec![row("a", Some(1.5), Some(64)), nested, both]),
        );
        let get = |name: &str| projects.iter().find(|p| p.project == name).expect(name);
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
        let projects = joined(
            vec![stored("a"), stored("c")],
            &share(vec![row("a", Some(1.5), Some(64)), row("b", None, None)]),
        );
        let get = |name: &str| projects.iter().find(|p| p.project == name).expect(name);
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
        let projects = joined(vec![stored("a")], &unknown);
        assert_eq!((projects[0].cpu_threads, projects[0].memory), (None, None));
    }

    #[test]
    fn while_a_lease_cannot_be_read_no_project_reads_as_idle() {
        let projects = joined(
            vec![stored("a"), stored("c")],
            &share_with(vec![row("a", None, None)], 1),
        );
        for p in &projects {
            assert_eq!((p.cpu_threads, p.memory), (None, None), "{}", p.project);
        }
    }
}
