//! What is noted of a kind of fault, and that an answer outlives everything that can happen to it.

use super::super::notes::{Note, State, seen};
use super::super::{Kind, decline, line, sent, undo};
use super::{DAY_1, DAY_2, TestHome, URL};
use serde_json::{Value, json};
use std::path::Path;

const WAITS: Kind = Kind::WaitsAlone;
const SLOW: Kind = Kind::SlowItself;

/// One more run that shows these kinds.
fn run(home: &Path, kinds: &[Kind], at_ms: u64) -> Vec<Note> {
    seen(home, kinds, at_ms).expect("the home notes it")
}

/// What a run of `version` that shows [`WAITS`] on the second day says of it.
fn said(home: &Path, version: &str) -> (Value, String) {
    let notes = run(home, &[WAITS], DAY_2);
    let note = line::note(&notes[0], version, DAY_2);
    let said = note["said"].as_str().expect("words").to_owned();
    (note["state"].clone(), said)
}

fn open(said: &str) -> (Value, String) {
    (json!("open"), said.to_owned())
}

/// A report about `fastgate` that was sent on the first day.
fn reported(home: &Path, fastgate: &str) {
    let answer = json!({"at_ms": DAY_1, "version": fastgate, "url": URL});
    let file = home.join("reports/fault-waits-alone-reported.json");
    std::fs::write(file, answer.to_string()).expect("the answer");
}

#[test]
fn every_run_that_shows_a_fault_says_how_often_it_was_seen() {
    let home = TestHome::new();
    run(home.path(), &[WAITS], DAY_1);
    let first = line::note(&run(home.path(), &[SLOW], DAY_2)[0], "0.11.0", DAY_2);
    assert_eq!(first["said"], "not reported yet (seen for the first time)");
    let expected = json!({
        "times": 1, "first_ms": DAY_2, "last_ms": DAY_2, "version": crate::version::shown(),
    });
    assert_eq!(first["seen"], expected);
    for times in 2..5 {
        let told = format!("not reported yet (seen {times} times since 1 January)");
        assert_eq!(said(home.path(), "0.11.0"), open(&told));
    }
    let much_later = line::note(
        &run(home.path(), &[WAITS], DAY_2)[0],
        "0.11.0",
        DAY_2 + 400 * (DAY_2 - DAY_1),
    );
    let told = "not reported yet (seen 5 times since 1 January 2027)";
    assert_eq!(much_later["said"], told);
}

#[test]
fn a_reported_fault_is_open_again_once_a_newer_version_shows_it() {
    let home = TestHome::new();
    run(home.path(), &[WAITS], DAY_1);
    reported(home.path(), "0.11.0");
    let told = format!("reported on 1 January: {URL}");
    let is = (json!("reported"), told);
    assert_eq!(said(home.path(), "0.11.0"), is);
    assert_eq!(said(home.path(), "0.10.13"), is, "an older version");
    let told = format!("reported for 0.11.0 on 1 January ({URL}), and 0.11.1 still shows it");
    assert_eq!(said(home.path(), "0.11.1"), open(&told));

    sent(home.path(), WAITS, "https://example.com/2").expect("the report is noted");
    let notes = run(home.path(), &[WAITS, SLOW], DAY_2);
    let report = notes[0].reported.as_ref().expect("a report");
    assert_eq!(report.url.as_deref(), Some("https://example.com/2"));
    assert_eq!(report.version.as_deref(), Some(crate::version::shown()));
    assert_eq!(notes[1].reported, None, "another kind");
}

#[test]
fn a_no_holds_in_every_version_until_it_is_taken_back() {
    let home = TestHome::new();
    run(home.path(), &[WAITS], DAY_1);
    assert!(!undo(home.path(), WAITS).expect("nothing to take back"));
    decline(home.path(), WAITS).expect("the no is kept");
    for version in ["0.11.0", "99.0.0"] {
        let (state, told) = said(home.path(), version);
        assert_eq!(state, "declined");
        assert!(told.starts_with("the user said no on "), "{told}");
    }
    reported(home.path(), "0.11.0");
    assert_eq!(said(home.path(), "0.11.0").0, "declined", "a no goes first");
    assert!(undo(home.path(), WAITS).expect("taken back"));
    assert_eq!(said(home.path(), "0.11.0").0, "reported");
}

/// Runs that end at once write the counts over each other, and a user answers meanwhile.
#[test]
fn runs_that_end_at_once_can_lose_a_count_and_never_an_answer() {
    const RUNS: u64 = 8;
    const TIMES: u64 = 20;
    let home = TestHome::new();
    std::thread::scope(|scope| {
        for _ in 0..RUNS {
            scope.spawn(|| {
                for _ in 0..TIMES {
                    run(home.path(), &[WAITS, SLOW], DAY_1);
                }
            });
        }
        scope.spawn(|| {
            sent(home.path(), WAITS, URL).expect("the report is noted");
            decline(home.path(), SLOW).expect("the no is kept");
        });
    });
    let notes = run(home.path(), &[WAITS, SLOW], DAY_2);
    for (note, state) in notes.iter().zip([State::Reported, State::Declined]) {
        assert_eq!(note.state(crate::version::shown()), state);
        let times = note.seen.times;
        assert!((2..=RUNS * TIMES + 1).contains(&times), "{times}");
        assert_eq!(note.seen.first_ms, DAY_1, "the record was never torn");
    }
}

#[test]
fn a_damaged_record_costs_the_counts_and_a_damaged_answer_still_counts() {
    let home = TestHome::new();
    run(home.path(), &[WAITS, SLOW], DAY_1);
    sent(home.path(), WAITS, URL).expect("the report is noted");
    decline(home.path(), SLOW).expect("the no is kept");
    let counts = home.path().join("reports/faults-seen.json");
    let states = || {
        let notes = run(home.path(), &[WAITS, SLOW], DAY_2);
        let state = |note: &Note| (note.seen.times, note.state(crate::version::shown()));
        [state(&notes[0]), state(&notes[1])]
    };
    for damage in ["{", "[]", "", "{\"kinds\": {\"waits-alone\": 3}}"] {
        std::fs::write(&counts, damage).expect("a broken record");
        let expected = [(1, State::Reported), (1, State::Declined)];
        assert_eq!(states(), expected, "{damage}");
    }
    for answer in ["fault-waits-alone-reported", "fault-slow-itself-declined"] {
        let file = home.path().join(format!("reports/{answer}.json"));
        std::fs::write(file, "{").expect("a broken answer");
    }
    assert_eq!(states(), [(2, State::Reported), (2, State::Declined)]);
    let note = &run(home.path(), &[WAITS], DAY_2)[0];
    assert_eq!(line::note(note, "0.11.0", DAY_2)["said"], "reported");
}

#[test]
fn nothing_is_noted_where_the_user_turned_it_off_or_there_is_no_home() {
    let home = TestHome::new();
    let config = home.path().join("fastgate.yaml");
    for setting in ["ask-to-report: false\n", "ask-to-report: [\n"] {
        std::fs::write(&config, setting).expect("the setting");
        assert_eq!(seen(home.path(), &[WAITS], DAY_1), None, "{setting}");
    }
    assert!(!home.path().join("reports/faults-seen.json").exists());
    assert_eq!(seen(Path::new("/nonexistent"), &[WAITS], DAY_1), None);
    std::fs::remove_file(&config).expect("removed");
    let _ = std::fs::remove_dir_all(home.path().join("reports"));
    assert_eq!(run(home.path(), &[WAITS], DAY_1)[0].seen.times, 1);
    let again = run(home.path(), &[WAITS], DAY_2);
    assert_eq!(again[0].seen.times, 2, "the folder is made for the counts");
}
