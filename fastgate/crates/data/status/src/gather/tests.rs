use super::*;
use crate::RunList;

mod reads;

fn setup() -> Setup {
    Setup {
        home: Err("no home in this test".into()),
        folder: PathBuf::from("/"),
        config: None,
        version: "0.0.0".into(),
        disk: Disk::Background,
        whole: false,
        runs: Runs::Setting,
    }
}

fn gatherer() -> Gatherer {
    Gatherer::new(setup())
}

#[test]
fn the_case_lists_say_why_they_were_not_read_until_a_view_wants_them() {
    let mut g = gatherer();
    let why = |g: &Gatherer| match g.cases_part() {
        Part::None { why } => why,
        other => panic!("expected none, got {other:?}"),
    };
    assert!(why(&g).contains("only while it shows them"), "{}", why(&g));
    g.want_cases(true);
    assert_eq!(why(&g), "not read yet");
}

/// A store that an older fastgate wrote last may still hold commands in its own layout, so its
/// commands and their sums are unknown, with the reason, and never zero runs.
#[test]
fn a_store_older_than_the_kept_commands_says_unknown_and_why() {
    use fastgate_analytics::store::MIGRATIONS;
    let home = tempfile::tempdir().expect("temp");
    let path = fastgate_store::Area::Store.path(home.path());
    std::fs::create_dir_all(path.parent().expect("a folder")).expect("the store's folder");
    // Schema 9 is the first that keeps commands.
    let before = MIGRATIONS
        .iter()
        .position(|m| m.version == 9)
        .expect("the commands step");
    drop(fastgate_analytics::Store::open_at(&path, &MIGRATIONS[..before]).expect("a store"));
    let mut g = Gatherer::new(Setup {
        home: Ok(home.path().to_owned()),
        ..setup()
    });
    g.capabilities = Some(Vec::new());
    g.want_activity(true);
    let status = g.first();
    assert_eq!(unknown_why(&status.commands), Some(commands::OLDER_STORE));
    assert_eq!(unknown_why(&status.activity), Some(commands::OLDER_STORE));
}

/// The reason of a part that is unknown, `None` for any other part.
fn unknown_why<T>(part: &Part<T>) -> Option<&str> {
    match part {
        Part::Unknown { why } => Some(why),
        _ => None,
    }
}

/// A command of 4 seconds that passed, as fastgate keeps it.
fn kept_command(started_ms: i64) -> fastgate_analytics::commands::Command {
    fastgate_analytics::commands::Command {
        id: "a".into(),
        short_id: None,
        project: "p".into(),
        started_ms,
        saved_ms: None,
        uncommitted: None,
        command: "run".into(),
        args: None,
        started_by: fastgate_base::starter::Starter::Person,
        worktree: "/w".into(),
        commit: None,
        filter: None,
        fastgate: "0".into(),
        report: None,
        exit: 0,
        whole: std::time::Duration::from_secs(4),
        parts: Err("not split".into()),
        wait_reason: None,
        wait_kind: None,
        edited: None,
        grant_bytes: None,
        grant_threads: None,
        widths: None,
        targets: Vec::new(),
        reused: Vec::new(),
        units: Vec::new(),
        failures: Vec::new(),
        graph: None,
    }
}

#[test]
fn the_activity_is_read_only_while_a_view_wants_it_and_then_stays() {
    let home = tempfile::tempdir().expect("temp");
    let path = fastgate_store::Area::Store.path(home.path());
    std::fs::create_dir_all(path.parent().expect("a folder")).expect("the store's folder");
    let mut store =
        fastgate_analytics::Store::open_at(&path, fastgate_analytics::store::MIGRATIONS)
            .expect("a store");
    let started = i64::try_from(now_ms()).expect("now") - 60_000;
    let command = kept_command(started);
    let ended = fastgate_analytics::commands::Ended {
        command: Some(&command),
        ..Default::default()
    };
    fastgate_analytics::commands::record_ended(&mut store, ended).expect("a command");
    drop(store);
    let mut g = Gatherer::new(Setup {
        home: Ok(home.path().to_owned()),
        ..setup()
    });
    g.capabilities = Some(Vec::new());
    let why = |status: &Status| status.activity.why().map(str::to_owned);
    assert_eq!(
        why(&g.first()).as_deref(),
        Some(crate::doc::ACTIVITY_NOT_ASKED)
    );
    g.want_activity(true);
    let read = g.first().activity;
    let read = read.read().expect("read while wanted");
    assert_eq!(
        (read.keep_days, read.days.len(), read.days[0].runs),
        (90, 1, 1)
    );
    assert_eq!(read.oldest_ms, Some(started));
    g.want_activity(false);
    assert!(g.first().activity.read().is_some(), "the last read stays");
}

#[test]
fn a_refresh_while_the_build_folders_are_walked_starts_no_second_walk() {
    let mut g = gatherer();
    g.builds_started = Some(Instant::now());
    g.walking.store(true, Ordering::Release);
    g.refresh_all();
    assert!(
        g.builds_started.is_some(),
        "the running walk answers the refresh"
    );
    g.walking.store(false, Ordering::Release);
    g.refresh_all();
    assert!(
        g.builds_started.is_none(),
        "with no walk running, a refresh walks again"
    );
}

#[test]
fn a_clock_that_is_set_back_leaves_no_points_of_the_future() {
    let mut g = gatherer();
    g.capabilities = Some(Vec::new());
    let first = g.first();
    g.recent.clear();
    let mut at = |at_ms: u64| {
        let mut status = first.clone();
        status.at_ms = at_ms;
        let points = g.remember(status).recent;
        points.iter().map(|p| p.at_ms).collect::<Vec<_>>()
    };
    at(900_000);
    assert_eq!(at(901_000), [900_000, 901_000]);
    assert_eq!(at(600_000), [600_000], "five minutes back");
    assert_eq!(at(601_000), [600_000, 601_000]);
}

#[test]
fn a_run_that_leaves_the_queue_is_noticed_and_one_that_comes_is_not() {
    let view = |runs: &[&str]| {
        let mut view = crate::wait::tests::view(Vec::new(), Vec::new());
        for run in runs {
            let mut lease = crate::wait::tests::holder("api", None, false);
            lease.run = (*run).to_owned();
            view.running.push(lease);
        }
        Part::Read(view)
    };
    assert!(one_left(&view(&["a", "b"]), &view(&["b"])));
    assert!(!one_left(&view(&["a"]), &view(&["a", "b"])));
    let unread = Part::Unknown { why: "w".into() };
    assert!(!one_left(&view(&["a"]), &unread), "it may still run");
}

/// Commands of `ids`, each of its project, the newest last.
fn store_with(home: &std::path::Path, ids: &[(&str, &str)]) {
    let path = fastgate_store::Area::Store.path(home);
    std::fs::create_dir_all(path.parent().expect("a folder")).expect("the store's folder");
    let mut store =
        fastgate_analytics::Store::open_at(&path, fastgate_analytics::store::MIGRATIONS)
            .expect("a store");
    let started = i64::try_from(now_ms()).expect("now") - 600_000;
    store
        .batch(|tx| {
            for (n, (id, project)) in ids.iter().enumerate() {
                tx.execute(
                    "INSERT INTO command_run (id, project, started_ms, command, worktree, fastgate,
                       exit, whole_ns)
                     VALUES (?1, ?2, ?3, 'run', '/w', '0', 0, 4000000000)",
                    (id, project, started + i64::try_from(n).expect("n")),
                )?;
            }
            Ok(())
        })
        .expect("commands");
}

#[test]
fn the_lists_a_view_asks_for_are_read_at_once_and_stay_for_its_way_back() {
    let home = tempfile::tempdir().expect("temp");
    store_with(home.path(), &[("q1", "q"), ("p1", "p"), ("p2", "p")]);
    let mut g = Gatherer::new(Setup {
        home: Ok(home.path().to_owned()),
        ..setup()
    });
    g.capabilities = Some(Vec::new());
    let ids = |runs: &[crate::CommandRun]| -> Vec<String> {
        runs.iter().map(|r| r.id.clone()).collect()
    };
    let every = |status: &Status| {
        let c = status.commands.read().expect("read");
        (c.listed.limit, c.listed.without.clone(), ids(&c.runs))
    };
    let of = |list: &Option<Part<Shared<RunList>>>| {
        let list = list.as_ref().and_then(Part::read).expect("read");
        (list.from.clone(), ids(&list.runs))
    };
    let first = g.first();
    let all = ["p2", "p1", "q1"].map(String::from).to_vec();
    assert_eq!(every(&first), (1_000, Vec::new(), all.clone()));
    assert_eq!((first.project_runs, first.checkout_runs), (None, None));
    g.want_runs(RunsWanted {
        project: Some("q".into()),
        ..RunsWanted::default()
    });
    let inside = g.first();
    assert_eq!(every(&inside).2, all, "the list of every project stays");
    let project = "q".to_owned();
    let from = RunsFrom::Project {
        project,
        limit: 1_000,
    };
    let own = (from, vec!["q1".to_owned()]);
    assert_eq!(of(&inside.project_runs), own);
    g.want_runs(RunsWanted {
        without: vec!["p".into()],
        checkouts: true,
        project: None,
    });
    let outside = g.first();
    let without = vec!["p".to_owned()];
    // The runs of a hidden project take no place.
    let rest = (1_000, without.clone(), vec!["q1".to_owned()]);
    assert_eq!(every(&outside), rest);
    // All three ran in one checkout, whose last run was one of the hidden project.
    let last = (RunsFrom::Checkouts { without }, Vec::new());
    assert_eq!(of(&outside.checkout_runs), last);
    assert_eq!(of(&outside.project_runs), own, "as last read");
}

#[test]
fn the_view_lists_as_many_runs_as_the_setting_says_and_a_one_shot_document_its_own() {
    let home = tempfile::tempdir().expect("temp");
    store_with(home.path(), &[("p1", "p")]);
    let global = home.path().join("fastgate.yaml");
    std::fs::write(&global, "retention:\n  listed-runs: 200\n").expect("the global config");
    let limit = |runs: Runs| {
        let mut g = Gatherer::new(Setup {
            home: Ok(home.path().to_owned()),
            runs,
            ..setup()
        });
        g.capabilities = Some(Vec::new());
        let status = g.first();
        let c = status.commands.read().expect("read");
        c.listed.limit
    };
    assert_eq!(limit(Runs::Setting), 200);
    assert_eq!(limit(Runs::Exactly(100)), 100);
}

#[test]
fn the_window_of_runs_is_read_at_once_when_asked_and_left_out_when_not() {
    let home = tempfile::tempdir().expect("temp");
    store_with(home.path(), &[("q1", "q"), ("p1", "p"), ("p2", "p")]);
    let mut g = Gatherer::new(Setup {
        home: Ok(home.path().to_owned()),
        ..setup()
    });
    g.capabilities = Some(Vec::new());
    assert_eq!(g.first().runs_window, None);
    let ask = RunsAsk {
        project: Some("p".into()),
        since_ms: 0,
        by: crate::doc::RunsBy::Started,
        largest_first: true,
        find: Vec::new(),
        anchor: crate::doc::RunsAnchor::Run("p1".into()),
        around: 0,
        narrowed: true,
        without: Vec::new(),
    };
    g.want_runs_window(Some(ask.clone()));
    let status = g.first();
    let window = status
        .runs_window
        .as_ref()
        .and_then(Part::read)
        .expect("read at once");
    let ids: Vec<&str> = window.runs.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(
        (&window.asked, window.total, window.offset, ids),
        (&ask, 2, 1, vec!["p1"])
    );
    g.want_runs_window(None);
    assert_eq!(g.first().runs_window, None);
}
