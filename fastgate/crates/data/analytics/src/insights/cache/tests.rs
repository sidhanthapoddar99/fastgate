use super::*;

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
    let followed = track::read(&reader(&home), project.as_str()).unwrap();
    let held = followed
        .iter()
        .find(|entry| entry.key == track::key(matched[0]))
        .expect("the store follows the suggestion the refresh held");
    assert!(held.seen >= 1 && held.last_seen_ms.is_some(), "{held:?}");
    assert_eq!(held.status, track::Status::NotStarted);
}

fn reader(home: &Home) -> crate::Reader {
    crate::Reader::open(&home.path(Area::Store), crate::store::MIGRATIONS).unwrap()
}

#[test]
fn a_status_a_person_sets_is_kept_in_the_store_across_refreshes() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::fixture(dir.path());
    let a = ProjectId::explicit("a").unwrap();
    let deadline = || Instant::now() + std::time::Duration::from_secs(2);
    let fixed = track::Status::Fixed;
    let key = track::Named::Key("improve:unused:a");
    // A person may set a status before any gate stored a suggestion.
    let set = crate::insights::set_status(&home, &a, key, fixed)
        .unwrap()
        .expect("a key may be new");
    let unknown = track::Named::Id("00000000");
    assert!(
        crate::insights::set_status(&home, &a, unknown, fixed)
            .unwrap()
            .is_none()
    );
    assert!(refresh(&home, &a, Observation::default(), deadline()).is_some());
    assert!(refresh(&home, &a, Observation::default(), deadline()).is_some());
    assert_eq!(
        track::read(&reader(&home), a.as_str()).unwrap(),
        std::slice::from_ref(&set)
    );
    let all = track::read_all(&reader(&home)).unwrap();
    assert_eq!(all, [("a".to_owned(), vec![set])]);
    let snapshot = fs::read_to_string(project_directory(&home, &a).unwrap().join(SNAPSHOT));
    assert!(
        !snapshot.unwrap().contains("improve:unused"),
        "the file holds no status"
    );
}

/// The table is one additive step: the build before it still opens, reads and writes the store,
/// and a store written before it follows no suggestion.
#[test]
fn the_build_before_the_suggestion_table_still_uses_the_store() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::fixture(dir.path());
    let path = home.path(Area::Store);
    let before = &crate::store::MIGRATIONS[..crate::store::MIGRATIONS.len() - 1];
    drop(crate::Store::open_at(&path, before).unwrap());
    let old = crate::Reader::open(&path, crate::store::MIGRATIONS).unwrap();
    assert!(track::read_all(&old).unwrap().is_empty());
    let a = ProjectId::explicit("a").unwrap();
    let key = track::Named::Key("improve:unused:a");
    crate::insights::set_status(&home, &a, key, track::Status::Dropped)
        .unwrap()
        .expect("set");
    let mut older = crate::Store::open_at(&path, before).expect("the older build opens it");
    older.batch(|_| Ok(())).expect("the older build writes it");
}
