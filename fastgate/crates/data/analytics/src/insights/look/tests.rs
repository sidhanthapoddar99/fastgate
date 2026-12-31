use super::*;
use crate::commands::tests::{command, cost, keep};
use crate::insights::cache;
use crate::insights::{NativeUnit, Observation, UnitKind, note, read};

mod measured;

const NOON: i64 = 1_797_076_800_000;

fn project() -> ProjectId {
    ProjectId::explicit("p").expect("a project")
}

/// Works the suggestions of `p` out as a look at its newest command does.
fn found(home: &Home, configured: Configured) -> Vec<Insight> {
    let newest = Newest {
        command: "c".into(),
        short_id: None,
        worktree: "/w".into(),
        ended_ms: 1,
        runs: 1,
    };
    let saved = known(home.root(), &project()).expect("what is saved");
    let looked = newest.look(home.root(), &saved, Some(configured));
    looked.expect("a snapshot").suggestions
}

/// Keeps a gate that ran the target `t` and ended four seconds after `at`.
fn end(home: &Home, id: &str, at: i64) {
    let mut gate = command(id, at);
    gate.command = "gate".into();
    gate.targets.push(cost("t", Ok(1)));
    keep(&mut Store::open(home).expect("a store"), &gate);
}

fn lint(wall_ms: u64) -> Observation {
    Observation {
        native_units: vec![NativeUnit {
            name: "unit".into(),
            kind: UnitKind::Lint,
            wall_ms,
        }],
        ..Observation::default()
    }
}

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
fn native_variance_keeps_the_times_of_two_rungs_apart() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::fixture(dir.path());
    let typed = NativeUnit {
        name: "unit".into(),
        kind: UnitKind::Typecheck,
        wall_ms: 6_000,
    };
    for _ in 0..3 {
        let mut both = lint(1_000);
        both.native_units.push(typed.clone());
        note(&home, &project(), both);
    }
    assert!(found(&home, Configured::default()).is_empty());
    for _ in 0..3 {
        note(&home, &project(), lint(3_000));
    }
    let latest = found(&home, Configured::default());
    let units: Vec<_> = latest.iter().map(|s| (s.code.as_str(), s.kind)).collect();
    assert_eq!(units, [("FG6915", UnitKind::Lint)]);
    assert_eq!(
        latest[0].next,
        ["fastgate", "status", "--machine", "--json"]
    );
}

#[test]
fn a_look_is_due_once_after_a_measured_gate_and_counts_all_that_ended() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::fixture(dir.path());
    let look = || refresh(&home, &project(), Configured::default());
    assert!(look().is_none(), "nobody ran");
    keep(
        &mut Store::open(&home).expect("a store"),
        &command("nothing measured", NOON),
    );
    assert!(look().is_none(), "nothing measured says nothing new");
    for wall_ms in [2_000, 2_000, 2_000, 2_000, 5_000, 5_000] {
        note(&home, &project(), lint(wall_ms));
    }
    end(&home, "a", NOON);
    let first = look().expect("a look");
    let codes: Vec<_> = first.new_or_worse.iter().map(|one| &*one.code).collect();
    assert_eq!(codes, ["FG6915"]);
    assert!(look().is_none(), "no run since");
    let saved = read(home.root(), &project()).expect("read").expect("kept");
    assert_eq!(saved.read_at_ms, first.read_at_ms);

    // The last three bring the median up to the p95, and one look counts them all.
    for (id, at) in [("b", 10_000), ("c", 20_000), ("d", 30_000)] {
        note(&home, &project(), lint(5_000));
        end(&home, id, NOON + at);
    }
    let last = look().expect("a look");
    assert!(last.suggestions.is_empty(), "{:?}", last.suggestions);
    let reader = open_reader_within(home.root(), LOCKED).expect("read");
    let tracked = track::read(&reader.expect("a store"), "p").expect("tracked");
    let [entry] = &tracked[..] else {
        panic!("{tracked:?}")
    };
    assert_eq!((entry.seen, entry.missing), (1, 3));
    let by = entry.last.as_ref().map(|by| &*by.command);
    assert_eq!(by, Some("a"));
}

#[test]
fn a_look_waits_for_no_other_one_and_counts_no_run_twice() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::fixture(dir.path());
    end(&home, "a", NOON);
    let mut held = cache::Held::take(&home, &project()).expect("the file");
    assert!(refresh(&home, &project(), Configured::default()).is_none());
    held.saved.snapshot.read_at_ms = u64::try_from(NOON).expect("after 1970") + 60_000;
    assert!(held.write());
    drop(held);
    assert!(refresh(&home, &project(), Configured::default()).is_none());
}

#[test]
fn without_the_config_what_only_it_tells_stays_as_the_last_look_found_it() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::fixture(dir.path());
    end(&home, "a", NOON);
    let of = |code: &str| Insight {
        code: code.into(),
        target: "t".into(),
        kind: UnitKind::Test,
        subject: None,
        evidence: Default::default(),
        message: "from the last look".into(),
        next: Vec::new(),
        strength: 1,
    };
    let mut saved = Saved::new("p");
    saved.snapshot.suggestions = vec![of("FG6911"), of("FG6921"), of("FG6922")];
    let reader = open_reader_within(home.root(), LOCKED).expect("read");
    let reader = reader.expect("a store");
    let newest = Newest::find(&reader, "p", 0)
        .expect("read")
        .expect("a gate");
    let codes = |configured| {
        let looked = newest
            .look(home.root(), &saved, configured)
            .expect("a look");
        let codes = looked.suggestions.into_iter().map(|one| one.code);
        codes.collect::<Vec<_>>()
    };
    assert_eq!(codes(None), ["FG6921", "FG6922"]);
    assert!(codes(Some(Configured::default())).is_empty());
}
