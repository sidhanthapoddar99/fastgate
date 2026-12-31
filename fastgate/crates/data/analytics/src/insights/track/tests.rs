use super::*;
use std::collections::BTreeMap;

const DAY: u64 = 24 * 60 * 60 * 1_000;

fn insight(code: &str, target: &str, subject: Option<&str>) -> Insight {
    Insight {
        code: code.into(),
        target: target.into(),
        kind: UnitKind::Test,
        subject: subject.map(str::to_owned),
        evidence: BTreeMap::new(),
        message: "Split it.".into(),
        next: Vec::new(),
        strength: 1,
    }
}

/// The refresh of version 1 at this time.
fn at(at_ms: u64) -> Refresh {
    of_version("1.0.0", at_ms)
}

fn of_version(fastgate: &str, at_ms: u64) -> Refresh {
    Refresh {
        at_ms,
        by: ShownBy {
            command: format!("c{at_ms}"),
            fastgate: fastgate.into(),
            short_id: None,
        },
        runs: 1,
    }
}

fn seen_once() -> Tracked {
    let split = insight("FG6918", "cli-tests", None);
    Tracked::new(key(&split), 1).moved(Event::Seen(&at(1)))
}

fn missed(entry: Tracked, times: u32) -> Tracked {
    missed_by("1.0.0", entry, times)
}

fn missed_by(fastgate: &str, mut entry: Tracked, times: u32) -> Tracked {
    for time in 0..times {
        let refresh = of_version(fastgate, 10 + u64::from(time));
        entry = entry.moved(Event::Missed(&refresh));
    }
    entry
}

fn set_by(entry: &Tracked) -> Option<(SetBy, u64)> {
    entry.set.as_ref().map(|set| (set.by, set.at_ms))
}

#[test]
fn a_key_names_the_detector_the_unit_and_the_subject_and_its_id_is_stable() {
    let one = insight("FG6910", "core", Some("slow test"));
    assert_eq!(key(&one), "FG6910:test:core:slow test");
    assert_eq!(key(&insight("FG6918", "core", None)), "FG6918:test:core:");
    assert_eq!(id(&key(&one)), id("FG6910:test:core:slow test"));
    assert_eq!(id(&key(&one)).len(), 8);
    assert_ne!(id(&key(&one)), id("FG6910:test:core:other"));
    assert!(made(&key(&one)));
    for other in [
        "",
        "FG6910",
        "FG69101:test:core:",
        "sk-live:test:core:",
        "FG6910:x:core:",
        "FG6914:test:core:",
        "FG6999:test:core:",
    ] {
        assert!(!made(other), "{other}");
    }
}

#[test]
fn seen_counts_each_refresh_and_when_it_was_last() {
    let entry = seen_once();
    let again = entry.moved(Event::Seen(&at(5)));
    assert_eq!(
        (again.seen, again.first_ms, again.last_seen_ms),
        (2, 1, Some(5))
    );
    assert_eq!(again.status, Status::NotStarted);
    assert_eq!(again.shown(), "not-started");
}

#[test]
fn a_look_that_was_long_in_coming_counts_every_run_since_and_the_same_history_once() {
    let late = Refresh { runs: 7, ..at(8) };
    let entry = seen_once().moved(Event::Missed(&late));
    assert_eq!((entry.seen, entry.missing), (1, 7));
    let back = entry.moved(Event::Seen(&late));
    assert_eq!((back.seen, back.missing), (2, 0));
    assert_eq!(back.moved(Event::Seen(&late)).seen, 2);
}

#[test]
fn a_suggestion_missed_long_enough_is_fixed_by_fastgate() {
    let entry = missed(seen_once(), FIXED_AFTER - 1);
    assert_eq!(
        (entry.status, entry.missing),
        (Status::NotStarted, FIXED_AFTER - 1)
    );
    let entry = missed(entry, 1);
    assert_eq!(entry.status, Status::Fixed);
    assert!(matches!(set_by(&entry), Some((SetBy::Fastgate, _))));
    let working = seen_once().moved(Event::Set(Status::InProgress, 2, "1.0.0"));
    assert_eq!(missed(working, FIXED_AFTER).status, Status::Fixed);
}

#[test]
fn a_refresh_never_changes_what_a_person_dropped_or_called_fixed() {
    for status in [Status::Dropped, Status::Fixed] {
        let set = seen_once().moved(Event::Set(status, 2, "1.0.0"));
        let entry = missed(set, FIXED_AFTER * 2);
        assert_eq!(entry.status, status);
        assert!(matches!(set_by(&entry), Some((SetBy::Person, 2))));
    }
}

#[test]
fn a_key_only_a_person_set_is_not_missed() {
    let entry = Tracked::new("improve:reuse:p:test:core".into(), 1).moved(Event::Set(
        Status::InProgress,
        1,
        "1.0.0",
    ));
    let entry = missed(entry, FIXED_AFTER);
    assert_eq!((entry.status, entry.missing), (Status::InProgress, 0));
}

#[test]
fn one_fastgate_called_fixed_that_comes_back_starts_again() {
    let fixed = missed(seen_once(), FIXED_AFTER);
    let back = fixed.moved(Event::Seen(&at(50)));
    assert_eq!(
        (back.status, back.set, back.missing),
        (Status::NotStarted, None, 0)
    );
}

#[test]
fn one_a_person_called_fixed_that_comes_back_is_shown_not_addressed() {
    let fixed = seen_once().moved(Event::Set(Status::Fixed, 3, "1.0.0"));
    assert_eq!(fixed.shown(), "fixed");
    let back = fixed.moved(Event::Seen(&at(4)));
    assert_eq!(back.status, Status::Fixed, "what the person set stays");
    assert_eq!(back.shown(), "not-addressed");
}

#[test]
fn observe_adds_new_suggestions_misses_the_rest_and_forgets_old_ones() {
    let a = insight("FG6918", "a", None);
    let b = insight("FG6918", "b", None);
    let mut tracked = Vec::new();
    observe(&mut tracked, &[a.clone(), b.clone()], &at(1));
    observe(&mut tracked, std::slice::from_ref(&a), &at(2));
    let of = |tracked: &[Tracked], target: &str| {
        tracked
            .iter()
            .find(|t| t.key == key(&insight("FG6918", target, None)))
            .cloned()
    };
    assert_eq!(of(&tracked, "a").map(|t| t.seen), Some(2));
    assert_eq!(of(&tracked, "b").map(|t| t.missing), Some(1));
    observe(&mut tracked, &[a], &at(2 + FORGET_MS + DAY));
    assert!(
        of(&tracked, "b").is_none(),
        "b was neither seen nor set for 92 days"
    );
    let twice = [b.clone(), b];
    observe(&mut tracked, &twice, &at(3 + FORGET_MS + DAY));
    assert_eq!(
        of(&tracked, "b").map(|t| t.seen),
        Some(1),
        "one refresh counts once"
    );
}

#[test]
fn a_person_sets_a_known_id_or_any_key() {
    let mut tracked = vec![seen_once()];
    let known = tracked[0].id();
    let set = set(
        &mut tracked,
        Named::Id(&known),
        Status::Dropped,
        (9, "1.0.0"),
    )
    .expect("known");
    assert_eq!(
        (set.status, set_by(&set)),
        (Status::Dropped, Some((SetBy::Person, 9)))
    );
    assert!(
        super::set(
            &mut tracked,
            Named::Id("00000000"),
            Status::Fixed,
            (9, "1.0.0")
        )
        .is_none()
    );
    let new = super::set(
        &mut tracked,
        Named::Key("improve:unused:p"),
        Status::InProgress,
        (9, "1.0.0"),
    );
    assert_eq!(new.map(|t| t.status), Some(Status::InProgress));
    assert_eq!(tracked.len(), 2);
}

#[test]
fn a_suggestion_names_the_commands_that_first_and_last_held_it_and_their_versions() {
    let entry = seen_once().moved(Event::Seen(&of_version("2.0.0", 5)));
    let named = |by: &Option<ShownBy>| {
        by.as_ref()
            .map(|by| (by.command.clone(), by.fastgate.clone()))
    };
    let first = named(&entry.first);
    assert_eq!(first, Some(("c1".into(), "1.0.0".into())));
    assert_eq!(named(&entry.last), Some(("c5".into(), "2.0.0".into())));
    let unknown = Tracked {
        first: None,
        ..entry
    };
    let again = unknown.moved(Event::Seen(&at(9)));
    assert_eq!(again.first, None, "a later refresh is not the first one");
}

#[test]
fn one_that_stops_with_another_version_is_gone_and_not_fixed() {
    let entry = missed_by("2.0.0", seen_once(), FIXED_AFTER - 1);
    assert_eq!(entry.shown(), "not-started", "one quiet run says nothing");
    let entry = missed_by("2.0.0", entry, 1);
    assert_eq!((entry.status, entry.shown()), (Status::Fixed, GONE));
    let same = missed(seen_once(), FIXED_AFTER);
    assert_eq!(same.shown(), "fixed", "the version that held it looked");
    let unknown = Tracked {
        last: None,
        ..entry.clone()
    };
    assert_eq!(unknown.shown(), "fixed");
    let back = entry.moved(Event::Seen(&of_version("2.0.0", 90)));
    assert_eq!(back.shown(), "not-started");
}
