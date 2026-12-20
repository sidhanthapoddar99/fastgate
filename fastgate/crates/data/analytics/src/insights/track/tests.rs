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

fn seen_once() -> Tracked {
    let split = insight("FG6918", "cli-tests", None);
    Tracked::new(key(&split), 1).moved(Event::Seen(1, split))
}

fn missed(mut entry: Tracked, times: u32) -> Tracked {
    for at in 0..times {
        entry = entry.moved(Event::Missed(10 + u64::from(at)));
    }
    entry
}

#[test]
fn a_key_names_the_detector_the_unit_and_the_subject_and_its_id_is_stable() {
    let one = insight("FG6910", "core", Some("slow test"));
    assert_eq!(key(&one), "FG6910:test:core:slow test");
    assert_eq!(key(&insight("FG6918", "core", None)), "FG6918:test:core:");
    assert_eq!(id(&key(&one)), id("FG6910:test:core:slow test"));
    assert_eq!(id(&key(&one)).len(), 8);
    assert_ne!(id(&key(&one)), id("FG6910:test:core:other"));
}

#[test]
fn seen_counts_each_refresh_and_keeps_the_last_suggestion() {
    let entry = seen_once();
    let again = entry.moved(Event::Seen(5, insight("FG6918", "cli-tests", None)));
    assert_eq!(
        (again.seen, again.first_ms, again.last_seen_ms),
        (2, 1, Some(5))
    );
    assert_eq!(again.status, Status::NotStarted);
    assert_eq!(again.shown(), "not-started");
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
    assert!(matches!(entry.set, Some((SetBy::Fastgate, _))));
    let working = seen_once().moved(Event::Set(Status::InProgress, 2));
    assert_eq!(missed(working, FIXED_AFTER).status, Status::Fixed);
}

#[test]
fn a_refresh_never_changes_what_a_person_dropped_or_called_fixed() {
    for status in [Status::Dropped, Status::Fixed] {
        let set = seen_once().moved(Event::Set(status, 2));
        let entry = missed(set, FIXED_AFTER * 2);
        assert_eq!(entry.status, status);
        assert!(matches!(entry.set, Some((SetBy::Person, 2))));
    }
}

#[test]
fn a_key_only_a_person_set_is_not_missed() {
    let entry = Tracked::new("improve:reuse:p:test:core".into(), 1)
        .moved(Event::Set(Status::InProgress, 1));
    let entry = missed(entry, FIXED_AFTER);
    assert_eq!((entry.status, entry.missing), (Status::InProgress, 0));
}

#[test]
fn one_fastgate_called_fixed_that_comes_back_starts_again() {
    let fixed = missed(seen_once(), FIXED_AFTER);
    let back = fixed.moved(Event::Seen(50, insight("FG6918", "cli-tests", None)));
    assert_eq!(
        (back.status, back.set, back.missing),
        (Status::NotStarted, None, 0)
    );
}

#[test]
fn one_a_person_called_fixed_that_comes_back_is_shown_not_addressed() {
    let fixed = seen_once().moved(Event::Set(Status::Fixed, 3));
    assert_eq!(fixed.shown(), "fixed");
    let back = fixed.moved(Event::Seen(4, insight("FG6918", "cli-tests", None)));
    assert_eq!(back.status, Status::Fixed, "what the person set stays");
    assert_eq!(back.shown(), "not-addressed");
}

#[test]
fn observe_adds_new_suggestions_misses_the_rest_and_forgets_old_ones() {
    let a = insight("FG6918", "a", None);
    let b = insight("FG6918", "b", None);
    let mut tracked = Vec::new();
    observe(&mut tracked, &[a.clone(), b.clone()], 1);
    observe(&mut tracked, std::slice::from_ref(&a), 2);
    let of = |tracked: &[Tracked], target: &str| {
        tracked
            .iter()
            .find(|t| t.key == key(&insight("FG6918", target, None)))
            .cloned()
    };
    assert_eq!(of(&tracked, "a").map(|t| t.seen), Some(2));
    assert_eq!(of(&tracked, "b").map(|t| t.missing), Some(1));
    observe(&mut tracked, &[a], 2 + FORGET_MS + DAY);
    assert!(
        of(&tracked, "b").is_none(),
        "b was neither seen nor set for 92 days"
    );
    let many: Vec<Insight> = (0..MAX_TRACKED + 5)
        .map(|n| insight("FG6910", "t", Some(&n.to_string())))
        .collect();
    observe(&mut tracked, &many, 3 + FORGET_MS + DAY);
    assert_eq!(tracked.len(), MAX_TRACKED);
}

#[test]
fn a_person_sets_a_known_id_or_any_key() {
    let mut tracked = vec![seen_once()];
    let known = tracked[0].id();
    let set = set(&mut tracked, Named::Id(&known), Status::Dropped, 9).expect("known");
    assert_eq!(
        (set.status, set.set),
        (Status::Dropped, Some((SetBy::Person, 9)))
    );
    assert!(super::set(&mut tracked, Named::Id("00000000"), Status::Fixed, 9).is_none());
    let new = super::set(
        &mut tracked,
        Named::Key("improve:unused:p"),
        Status::InProgress,
        9,
    );
    assert_eq!(new.map(|t| t.status), Some(Status::InProgress));
    assert_eq!(tracked.len(), 2);
}
