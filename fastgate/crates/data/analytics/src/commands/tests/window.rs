//! The list of runs read in windows: the same runs in the same places whichever path reads them.

use super::*;

/// A run of `project` at `minute` that took `secs` and wrote `wrote` (`None`: unknown).
fn run_at(id: &str, project: &str, minute: i64, secs: u64, wrote: Option<u64>) -> Command {
    let mut c = command(id, NOON + minute * 60_000);
    c.project = project.into();
    c.whole = Duration::from_secs(secs);
    c.worktree = format!("/w/{}", minute % 3);
    c.targets = vec![cost(
        &format!("t{}", minute % 8 / 2),
        wrote.ok_or_else(|| "no cgroup".into()),
    )];
    c.exit = u8::from(minute % 5 == 0);
    c
}

/// 40 runs of two projects, with ties in every value.
fn store(dir: &Path) {
    let mut store = open(dir);
    for n in 0..40_i64 {
        let project = if n % 3 == 0 { "q" } else { "p" };
        let wrote = (n % 6 != 1).then_some(u64::try_from(n % 7).expect("small") * 100);
        let minute = n - n % 2;
        keep(
            &mut store,
            &run_at(
                &format!("r{n:02}"),
                project,
                minute,
                u64::try_from(n % 5).expect("small") + 1,
                wrote,
            ),
        );
    }
}

fn ask(by: By, largest_first: bool, find: &[&str], anchor: Anchor, around: usize) -> WindowAsk {
    WindowAsk {
        project: None,
        since_ms: NOON,
        by,
        largest_first,
        find: find
            .iter()
            .map(|w| Find {
                word: (*w).into(),
                worktrees: Vec::new(),
            })
            .collect(),
        anchor,
        around,
        narrowed: true,
        without: Vec::new(),
    }
}

fn read_window(dir: &Path, ask: &WindowAsk) -> Window {
    let reader = Reader::open(&dir.join("store.sqlite"), MIGRATIONS).expect("reader");
    window(&reader, NOW, ask).expect("read").expect("kept")
}

fn ids(w: &Window) -> Vec<String> {
    w.runs.iter().map(|r| r.id.clone()).collect()
}

/// The keyset path and the sorted one agree at every anchor, with the window cut the same way.
#[test]
fn a_window_about_any_run_holds_the_same_neighbours_by_either_path() {
    let dir = tempfile::tempdir().expect("temp");
    store(dir.path());
    for down in [true, false] {
        let all = read_window(dir.path(), &ask(By::Started, down, &[], Anchor::Top, 100));
        let list = ids(&all);
        assert_eq!((all.total, list.len()), (40, 40));
        let starts: Vec<i64> = all.runs.iter().map(|r| r.started_ms).collect();
        let mut sorted = starts.clone();
        sorted.sort_unstable();
        if down {
            sorted.reverse();
        }
        assert_eq!(starts, sorted);
        for (at, id) in list.iter().enumerate() {
            let (from, to) = (
                at.saturating_sub(3).min(40 - 7),
                (at.saturating_sub(3).min(40 - 7) + 7),
            );
            for find in [&[][..], &["run"][..]] {
                let w = read_window(
                    dir.path(),
                    &ask(By::Started, down, find, Anchor::Run(id.clone()), 3),
                );
                assert_eq!(
                    (w.total, w.offset, ids(&w)),
                    (40, from as u64, list[from..to].to_vec()),
                    "{id} {down} {find:?}"
                );
            }
        }
        for find in [&[][..], &["run"][..]] {
            let bottom = read_window(dir.path(), &ask(By::Started, down, find, Anchor::Bottom, 3));
            assert_eq!((bottom.offset, ids(&bottom)), (33, list[33..].to_vec()));
            let gone = read_window(
                dir.path(),
                &ask(By::Started, down, find, Anchor::Run("gone".into()), 3),
            );
            assert_eq!((gone.offset, ids(&gone)), (0, list[..7].to_vec()));
        }
    }
}

/// Each order is the column's, an unknown value last both ways, and ties stand newest first.
#[test]
fn every_order_reads_whole_and_puts_what_is_unknown_last() {
    let dir = tempfile::tempdir().expect("temp");
    store(dir.path());
    let wrote = |r: &Command| match r.targets[0].writes.as_ref() {
        Ok((bytes, _)) => Some(*bytes),
        Err(_) => None,
    };
    for down in [true, false] {
        let list = read_window(dir.path(), &ask(By::Wrote, down, &[], Anchor::Top, 100)).runs;
        let values: Vec<Option<u64>> = list.iter().map(wrote).collect();
        let known = values.iter().take_while(|v| v.is_some()).count();
        assert!(values[known..].iter().all(Option::is_none), "{values:?}");
        let mut want: Vec<u64> = values[..known].iter().flatten().copied().collect();
        want.sort_unstable();
        if down {
            want.reverse();
        }
        assert_eq!(
            values[..known]
                .iter()
                .flatten()
                .copied()
                .collect::<Vec<_>>(),
            want
        );
        let whole = read_window(dir.path(), &ask(By::Whole, down, &[], Anchor::Top, 100)).runs;
        for pair in whole.windows(2) {
            let ordered = match down {
                true => pair[0].whole >= pair[1].whole,
                false => pair[0].whole <= pair[1].whole,
            };
            assert!(ordered);
            if pair[0].whole == pair[1].whole {
                assert!(pair[0].started_ms >= pair[1].started_ms);
            }
        }
        let projects = read_window(dir.path(), &ask(By::Project, down, &[], Anchor::Top, 100)).runs;
        let firsts = (projects[0].project.as_str(), projects[39].project.as_str());
        assert_eq!(firsts, if down { ("q", "p") } else { ("p", "q") });
    }
}

/// A run is in the range when it ended in it, though it started before; one that ended before is
/// not, whichever path reads it.
#[test]
fn a_run_that_ended_in_the_range_is_listed_and_counted_though_it_started_before() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    keep(&mut store, &run_at("long", "p", -10, 3_600, Some(1)));
    keep(&mut store, &run_at("short", "p", -10, 60, Some(1)));
    keep(&mut store, &run_at("inside", "p", 5, 60, Some(1)));
    for find in [&[][..], &["run"][..]] {
        for down in [true, false] {
            let w = read_window(dir.path(), &ask(By::Started, down, find, Anchor::Top, 100));
            let mut listed = ids(&w);
            listed.sort();
            assert_eq!(
                (w.total, listed),
                (2, vec!["inside".to_owned(), "long".to_owned()])
            );
            let at = read_window(
                dir.path(),
                &ask(By::Started, down, find, Anchor::Run("long".into()), 0),
            );
            assert_eq!(
                (at.offset, ids(&at)),
                (u64::from(down), vec!["long".to_owned()])
            );
        }
    }
}

/// Without narrowed runs, those given `--filter` or `--case`, the list leaves them out of its
/// rows and its counts, by either path and in every order.
#[test]
fn a_list_without_narrowed_runs_leaves_them_out_of_its_rows_and_counts() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    for n in 0..6_i64 {
        let mut run = run_at(&format!("r{n}"), "p", n, 60, Some(1));
        run.filter = (n % 2 == 1).then(|| "--filter fmt".into());
        keep(&mut store, &run);
    }
    for by in [By::Started, By::Whole] {
        for find in [&[][..], &["p"][..]] {
            let mut full = ask(by, true, find, Anchor::Top, 100);
            full.narrowed = false;
            let w = read_window(dir.path(), &full);
            let mut listed = ids(&w);
            listed.sort();
            assert_eq!(
                (w.total, w.all, listed),
                (3, 3, vec!["r0".to_owned(), "r2".into(), "r4".into()])
            );
            let every = read_window(dir.path(), &ask(by, true, find, Anchor::Top, 100));
            assert_eq!((every.total, every.all), (6, 6));
        }
    }
}

/// A word is found in what a row shows: a target, the result, the starter, or a worktree the view
/// names by a word the store does not keep.
#[test]
fn find_looks_in_targets_results_starters_and_the_worktrees_a_word_names() {
    let dir = tempfile::tempdir().expect("temp");
    store(dir.path());
    let found = |find: Find| {
        let mut a = ask(By::Whole, true, &[], Anchor::Top, 100);
        a.find = vec![find];
        read_window(dir.path(), &a).runs
    };
    let word = |w: &str| Find {
        word: w.into(),
        worktrees: Vec::new(),
    };
    assert!(
        found(word("t3"))
            .iter()
            .all(|r| r.targets[0].target == "t3")
    );
    assert_eq!(found(word("t3")).len(), 10);
    assert!(found(word("failed")).iter().all(|r| r.exit == 1));
    assert_eq!(found(word("failed")).len(), 8);
    assert_eq!(found(word("unknown")).len(), 40);
    let main = Find {
        word: "main".into(),
        worktrees: vec!["/w/1".into()],
    };
    assert!(found(main).iter().all(|r| r.worktree == "/w/1"));
    assert!(found(word("nothing like it")).is_empty());
    let mut a = ask(By::Started, true, &["t3"], Anchor::Top, 2);
    let w = read_window(dir.path(), &a);
    assert_eq!(
        (w.total, w.all),
        (10, 40),
        "what was found, and of how many"
    );
    a.find.clear();
    let w = read_window(dir.path(), &a);
    assert_eq!((w.total, w.all), (40, 40));
}

/// Narrowed runs are hidden at first, so the list of full runs counts them along an index of full
/// runs only, of every project or of one, without reading a single kept command.
#[test]
fn the_full_runs_are_counted_along_their_own_index() {
    let dir = tempfile::tempdir().expect("temp");
    store(dir.path());
    let reader = Reader::open(&dir.path().join("store.sqlite"), MIGRATIONS).expect("reader");
    for (project, index) in [
        ("?1 IS NULL", "command_run_full_by_start"),
        ("c.project = ?1", "command_run_full_by_project"),
    ] {
        let sql = format!(
            "EXPLAIN QUERY PLAN SELECT count(*) FROM command_run c
             WHERE {project} AND c.started_ms >= ?2 AND c.started_ms < ?4 AND c.filter IS NULL"
        );
        let mut plan = reader.connection().prepare(&sql).expect("plan");
        let unbound = vec![None::<String>; plan.parameter_count()];
        let steps: Vec<String> = plan
            .query_map(rusqlite::params_from_iter(unbound), |row| row.get(3))
            .expect("steps")
            .collect::<Result<_, _>>()
            .expect("steps");
        assert!(
            steps
                .iter()
                .any(|s| s.contains(&format!("USING COVERING INDEX {index}"))),
            "{project}: {steps:?}"
        );
    }
}

/// A project left out is out of the rows and of both counts, by either path and about any run.
#[test]
fn a_project_left_out_is_in_no_row_and_no_count() {
    let dir = tempfile::tempdir().expect("temp");
    store(dir.path());
    for (by, find) in [
        (By::Started, &[][..]),
        (By::Whole, &[]),
        (By::Started, &["t3"]),
    ] {
        let whole = read_window(dir.path(), &ask(by, true, find, Anchor::Top, 100));
        let of_p = whole.runs.iter().filter(|r| r.project == "p");
        let want: Vec<String> = of_p.map(|r| r.id.clone()).collect();
        let without = |anchor, around| WindowAsk {
            without: vec!["q".into(), "it's".into()],
            ..ask(by, true, find, anchor, around)
        };
        let left = read_window(dir.path(), &without(Anchor::Top, 100));
        assert_eq!(ids(&left), want, "{by:?} {find:?}");
        assert_eq!((left.total, left.all), (want.len() as u64, 26));
        let last = want.last().expect("a run").clone();
        let about = read_window(dir.path(), &without(Anchor::Run(last), 2));
        assert_eq!(about.runs.last().map(|r| &r.id), want.last());
        assert_eq!(about.offset as usize + about.runs.len(), want.len());
    }
}
