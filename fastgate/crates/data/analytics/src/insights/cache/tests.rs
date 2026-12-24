use super::*;

mod measured;
use crate::insights::{Configured, Database};

#[test]
fn only_new_materially_worse_and_different_subjects_get_notices() {
    let finding = |subject: &str, strength| Insight {
        code: "FG6910".into(),
        target: "suite".into(),
        kind: UnitKind::Test,
        subject: Some(subject.into()),
        evidence: Default::default(),
        message: "slow".into(),
        next: Vec::new(),
        strength,
    };
    let past = [finding("one case", 1_000)];
    assert!(notices(&[finding("one case", 1_099)], &past).is_empty());
    assert_eq!(notices(&[finding("one case", 1_100)], &past).len(), 1);
    assert_eq!(notices(&[finding("another case", 1_000)], &past).len(), 1);
}

#[test]
fn snapshots_are_project_scoped_and_busy_publishers_do_not_wait() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::fixture(dir.path());
    let a = ProjectId::explicit("a").unwrap();
    let b = ProjectId::explicit("b").unwrap();
    let deadline = Instant::now() + std::time::Duration::from_secs(2);
    let cache = project_directory(&home, &a).unwrap();
    let lock = FileLock::exclusive(publisher_lock(&cache).unwrap()).unwrap();
    assert!(refresh(&home, &a, Observation::default(), deadline).is_none());
    assert!(read(home.root(), &a).unwrap().is_none());
    drop(lock);

    assert!(refresh(&home, &a, Observation::default(), deadline).is_some());
    assert!(read(home.root(), &a).unwrap().is_some());
    assert!(read(home.root(), &b).unwrap().is_none());
    assert_eq!(read_projects(home.root()).unwrap()[0].0, "a");

    let whole = fs::read(cache.join(SNAPSHOT)).unwrap();
    for torn in [&whole[..0], &whole[..whole.len() / 2], &[0; 40]] {
        fs::write(cache.join(SNAPSHOT), torn).unwrap();
        assert!(read(home.root(), &a).is_err(), "a view says it is damaged");
        assert!(refresh(&home, &a, Observation::default(), deadline).is_some());
        assert!(read(home.root(), &a).unwrap().is_some(), "a run heals it");
    }

    let other = project_directory(&home, &b).unwrap();
    fs::copy(cache.join(SNAPSHOT), other.join(SNAPSHOT)).unwrap();
    assert!(read(home.root(), &b).is_err());
}

#[test]
fn history_without_rung_provenance_is_never_used_for_a_native_trend() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::fixture(dir.path());
    let project = ProjectId::explicit("project").unwrap();
    let mut store = crate::Store::open(&home).unwrap();
    let untyped = [1_000, 1_000, 1_000, 6_000, 6_000, 6_000].map(|wall| ("unit", wall));
    crate::timings::record_native(&mut store, project.as_str(), untyped).unwrap();
    let deadline = || Instant::now() + std::time::Duration::from_secs(2);
    for _ in 0..3 {
        let observation = Observation {
            native_units: vec![
                NativeUnit {
                    name: "unit".into(),
                    kind: UnitKind::Lint,
                    wall_ms: 1_000,
                },
                NativeUnit {
                    name: "unit".into(),
                    kind: UnitKind::Typecheck,
                    wall_ms: 6_000,
                },
            ],
            ..Observation::default()
        };
        let latest = refresh(&home, &project, observation, deadline()).unwrap();
        assert!(latest.suggestions.is_empty());
    }
    let mut last = None;
    for _ in 0..3 {
        let observation = Observation {
            native_units: vec![NativeUnit {
                name: "unit".into(),
                kind: UnitKind::Lint,
                wall_ms: 3_000,
            }],
            ..Observation::default()
        };
        last = refresh(&home, &project, observation, deadline());
    }
    let latest = last.unwrap();
    let matched: Vec<_> = latest
        .suggestions
        .iter()
        .filter(|insight| insight.code == "FG6914")
        .collect();
    assert_eq!(matched.len(), 1);
    assert_eq!(matched[0].kind, UnitKind::Lint);
}

#[test]
fn a_runs_own_time_and_its_server_give_the_suggestion_until_the_image_is_another() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::fixture(dir.path());
    let project = ProjectId::explicit("project").unwrap();
    let targets = [crate::timings::TargetRow {
        target: "api".into(),
        status: "passed".into(),
        completion: crate::timings::Completion::Complete,
        wall: std::time::Duration::from_secs(40),
        waits: Default::default(),
        tests: Default::default(),
        tool: None,
        peak_bytes: None,
        peak_scope: None,
        log: None,
    }];
    let codes = |target: &str, version: &str| {
        let server = Database {
            target: target.into(),
            image: "postgres:18-alpine".into(),
            version: version.into(),
        };
        let observation = Observation {
            current: vec![crate::insights::CurrentRun {
                id: "run",
                started_ms: 1,
                width: 8,
                filtered: false,
                over_full: false,
                targets: &targets,
                cases: &[],
            }],
            configured: Configured {
                databases: vec![server],
                ..Configured::default()
            },
            ..Observation::default()
        };
        let deadline = Instant::now() + std::time::Duration::from_secs(2);
        let latest = refresh(&home, &project, observation, deadline).unwrap();
        let codes = latest.suggestions.into_iter().map(|found| found.code);
        codes.collect::<Vec<_>>()
    };
    assert_eq!(
        codes("api", "PostgreSQL 18.7 on x86_64-pc-linux-musl"),
        ["FG6919"]
    );
    assert!(codes("web", "PostgreSQL 18.7 on x86_64-pc-linux-musl").is_empty());
    assert!(codes("api", "PostgreSQL 18.7 on x86_64-pc-linux-gnu").is_empty());
}
