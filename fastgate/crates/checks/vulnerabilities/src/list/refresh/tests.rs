use super::*;
use crate::language::Language::{Npm, Rust};
use crate::testing::{Osv, home, record};

const NOW: When = When::Now;

fn read(home: &Home, source: &Source, malware: bool) -> Vec<Result<usize, String>> {
    let done = refresh(home, source, &[], malware, NOW).expect("a refresh");
    done.into_iter().map(|one| one.outcome).collect()
}

fn ids(home: &Home, language: Language, package: &str) -> Vec<String> {
    let table = Table::open(home).expect("a table");
    let about = table.about(language, package).expect("read");
    about.into_iter().map(|(detail, _)| detail.id).collect()
}

fn state(home: &Home, language: Language) -> ListState {
    let table = Table::open(home).expect("a table");
    table.state(language).expect("read").expect("a list")
}

fn want(home: &Home, language: Language) {
    let mut table = Table::open(home).expect("a table");
    table.want(&[language]).expect("noted");
}

#[test]
fn a_list_is_read_whole_and_then_only_its_changes() {
    let (osv, (_keep, home)) = (Osv::new(), home());
    let source = Source::at(&osv.serve());
    for n in 1..=3 {
        osv.put(Rust, record(&format!("GHSA-{n}"), Rust, "web", "1.0.0", n));
    }
    want(&home, Rust);
    assert_eq!(read(&home, &source, false), [Ok(3)]);
    assert_eq!(osv.asked(), ["crates.io/all.zip"]);
    assert_eq!(read(&home, &source, false), [Ok(0)], "nothing changed");
    assert_eq!(osv.asked(), ["crates.io/modified_id.csv"]);
    let before = state(&home, Rust);

    osv.put(Rust, record("GHSA-2", Rust, "other", "1.0.0", 9));
    osv.put(Rust, record("GHSA-4", Rust, "web", "2.0.0", 8));
    assert_eq!(read(&home, &source, false), [Ok(2)]);
    let one_by_one = [
        "crates.io/modified_id.csv",
        "crates.io/GHSA-2.json",
        "crates.io/GHSA-4.json",
    ];
    assert_eq!(osv.asked(), one_by_one);
    assert_eq!(ids(&home, Rust, "web"), ["GHSA-1", "GHSA-3", "GHSA-4"]);
    assert_eq!(ids(&home, Rust, "other"), ["GHSA-2"]);
    assert!(state(&home, Rust).generation > before.generation);
}

#[test]
fn a_record_the_source_took_away_goes_with_the_next_whole_list() {
    let (osv, (_keep, home)) = (Osv::new(), home());
    let source = Source::at(&osv.serve());
    osv.put(Rust, record("GHSA-1", Rust, "web", "1.0.0", 1));
    osv.put(Rust, record("GHSA-2", Rust, "web", "1.0.0", 2));
    want(&home, Rust);
    read(&home, &source, false);
    osv.remove(Rust, "GHSA-1");
    let mut table = Table::open(&home).expect("a table");
    let long_ago = now_ms() - WHOLE_MS - 1;
    table.change(Rust, long_ago, &[], true).expect("written");
    assert_eq!(read(&home, &source, false), [Ok(1)]);
    assert_eq!(ids(&home, Rust, "web"), ["GHSA-2"]);
}

#[test]
fn a_failed_read_keeps_the_old_list_and_says_why() {
    let (osv, (_keep, home)) = (Osv::new(), home());
    let source = Source::at(&osv.serve());
    osv.put(Rust, record("GHSA-1", Rust, "web", "1.0.0", 1));
    osv.put(Rust, record("GHSA-2", Rust, "web", "1.0.0", 2));
    want(&home, Rust);
    let whole = osv.zip("crates.io");
    // Cut in the middle, a flipped byte in the first record, an error, and no zip at all.
    let mut flipped = whole.clone();
    flipped[60] ^= 0xff;
    let broken = [
        (200, whole[..whole.len() / 3].to_vec()),
        (200, flipped),
        (503, Vec::new()),
        (200, b"<html>".to_vec()),
    ];
    for (status, bytes) in &broken {
        osv.once("crates.io/all.zip", *status, bytes.clone());
        assert!(read(&home, &source, false)[0].is_err(), "{status}");
        assert_eq!(
            state(&home, Rust).refreshed_ms,
            None,
            "never counts as read"
        );
        assert!(state(&home, Rust).error.is_some());
    }
    assert_eq!(read(&home, &source, false), [Ok(2)]);
    let good = state(&home, Rust);
    assert_eq!(good.error, None);

    osv.put(Rust, record("GHSA-3", Rust, "web", "1.0.0", 3));
    osv.once("crates.io/modified_id.csv", 200, b"nonsense".to_vec());
    assert!(read(&home, &source, false)[0].is_err());
    let after = state(&home, Rust);
    assert_eq!(
        after.refreshed_ms, good.refreshed_ms,
        "a failed try is no refresh"
    );
    assert_eq!(ids(&home, Rust, "web"), ["GHSA-1", "GHSA-2"]);
    // One record that is missing makes it read the whole list.
    osv.once("crates.io/GHSA-3.json", 404, Vec::new());
    assert_eq!(read(&home, &source, false), [Ok(3)]);
}

#[test]
fn npms_malware_is_left_out_and_taken_in_by_the_setting() {
    let (osv, (_keep, home)) = (Osv::new(), home());
    let source = Source::at(&osv.serve());
    osv.put(Npm, record("GHSA-1", Npm, "web", "1.0.0", 1));
    osv.put(Npm, record("MAL-2", Npm, "web", "1.0.0", 2));
    want(&home, Npm);
    assert_eq!(read(&home, &source, false), [Ok(1)]);
    assert_eq!(
        osv.asked(),
        ["npm/all.zip"; 3],
        "its end and directory first"
    );
    osv.put(Npm, record("MAL-3", Npm, "web", "1.0.0", 3));
    assert_eq!(read(&home, &source, false), [Ok(0)]);
    assert_eq!(read(&home, &source, true), [Ok(3)], "read whole again");
    assert!(state(&home, Npm).malware);
    assert_eq!(ids(&home, Npm, "web"), ["GHSA-1", "MAL-2", "MAL-3"]);
    assert_eq!(read(&home, &source, false), [Ok(1)], "and out again");
}

#[test]
fn a_record_after_npms_malware_is_never_missed() {
    let (osv, (_keep, home)) = (Osv::new(), home());
    let source = Source::at(&osv.serve());
    osv.put(Npm, record("MAL-2", Npm, "web", "1.0.0", 2));
    osv.put(Npm, record("ZZZ-3", Npm, "web", "1.0.0", 3));
    want(&home, Npm);
    assert_eq!(read(&home, &source, false), [Ok(1)]);
    assert_eq!(ids(&home, Npm, "web"), ["ZZZ-3"]);
    // Neither when the server knows no ranges, so the end cannot be asked for alone.
    osv.without_ranges();
    clear_and_want(&home);
    assert_eq!(read(&home, &source, false), [Ok(1)]);
    assert_eq!(ids(&home, Npm, "web"), ["ZZZ-3"]);
}

#[test]
fn an_index_cut_at_the_end_of_a_line_is_no_answer() {
    let (osv, (_keep, home)) = (Osv::new(), home());
    let source = Source::at(&osv.serve());
    osv.put(Rust, record("GHSA-1", Rust, "web", "1.0.0", 1));
    want(&home, Rust);
    assert_eq!(read(&home, &source, false), [Ok(1)]);
    let before = state(&home, Rust);
    osv.put(Rust, record("GHSA-2", Rust, "web", "1.0.0", 2));
    // The known line comes, and the changed one after it does not.
    let known = b"2026-01-01T00:00:00.1Z,GHSA-1\n".to_vec();
    osv.cut("crates.io/modified_id.csv", known);
    assert!(read(&home, &source, false)[0].is_err());
    assert_eq!(state(&home, Rust).refreshed_ms, before.refreshed_ms);
    assert_eq!(read(&home, &source, false), [Ok(1)]);
}

#[test]
fn a_changed_setting_for_malware_is_due_at_once() {
    let long_ago = now_ms() - 2 * HOUR_MS;
    let state = |malware| ListState {
        refreshed_ms: Some(long_ago),
        tried_ms: Some(long_ago),
        malware,
        ..ListState::default()
    };
    let due = |language, state, malware| due(Every(1), language, Some(&state), malware);
    assert!(!due(Npm, state(false), false) && due(Npm, state(false), true));
    assert!(due(Npm, state(true), false));
    let just_now = ListState {
        refreshed_ms: Some(now_ms()),
        tried_ms: Some(now_ms()),
        ..state(false)
    };
    assert!(
        due(Npm, just_now, true),
        "also when it was read a moment ago"
    );
    assert!(!due(Rust, state(true), false), "it always has them");
}

fn clear_and_want(home: &Home) {
    super::super::clear(home).expect("removed");
    want(home, Npm);
}

#[test]
fn a_refresh_by_itself_reads_a_list_that_is_due_and_yields_to_another() {
    let (osv, (_keep, home)) = (Osv::new(), home());
    let source = Source::at(&osv.serve());
    osv.put(Rust, record("GHSA-1", Rust, "web", "1.0.0", 1));
    let due = |languages: &[Language]| {
        refresh(&home, &source, languages, false, When::Due(Every(1))).expect("a refresh")
    };
    let other = only_one(&home, NOW).expect("locked");
    assert_eq!(due(&[Rust]), []);
    assert!(osv.asked().is_empty());
    drop(other);
    assert_eq!(due(&[Rust]).len(), 1);
    assert_eq!(due(&[Rust]), [], "read a moment ago");
}

#[test]
fn a_list_is_due_after_its_days_and_a_failed_try_waits_an_hour() {
    let day = |n: u64| n * DAY_MS;
    let state = |refreshed, tried| ListState {
        refreshed_ms: Some(refreshed),
        tried_ms: Some(tried),
        ..ListState::default()
    };
    let daily = Every(1);
    assert!(daily.due(None, 0));
    assert!(!daily.due(Some(&state(day(5), day(5))), day(6) - 1));
    assert!(daily.due(Some(&state(day(5), day(5))), day(6)));
    assert!(!daily.due(Some(&state(day(5), day(6))), day(6) + HOUR_MS - 1));
    assert!(daily.due(Some(&state(day(5), day(6))), day(6) + HOUR_MS));
    assert!(
        daily.due(Some(&state(day(5), day(5))), day(4)),
        "the clock went back"
    );
    assert!(!Every(0).due(None, 0), "never by itself");
    assert!(!daily.too_old(0, day(7)) && daily.too_old(0, day(7) + 1));
    assert!(!Every(10).too_old(0, day(20)) && Every(10).too_old(0, day(20) + 1));
    assert!(Every(0).too_old(0, day(8)));
}

#[test]
fn a_refresh_that_was_killed_waits_like_one_that_failed() {
    let (_keep, home) = home();
    want(&home, Npm);
    let mut table = Table::open(&home).expect("a table");
    table.began(&[Npm], now_ms()).expect("noted");
    let state = state(&home, Npm);
    assert!(state.error.is_some() && !due(Every(1), Npm, Some(&state), false));
    // Neither does a changed setting start it again at once.
    let state = ListState {
        refreshed_ms: Some(1),
        ..state
    };
    assert!(!due(Every(1), Npm, Some(&state), true));
}
