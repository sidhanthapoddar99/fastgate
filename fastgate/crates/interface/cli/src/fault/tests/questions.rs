//! When the question comes, and how it reads.

use super::super::{End, Found, Kind, asked, decline, for_agent, for_person, once, place, sent};
use fastgate_store::Home;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use tempfile::TempDir;

const DAY_MS: u64 = 24 * 60 * 60 * 1000;
const NOW: u64 = 1_800_000_000_000;

struct Place {
    _dir: TempDir,
    home: PathBuf,
}

impl Place {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("temp");
        let home = Home::fixture(dir.path().join("home")).root().to_owned();
        Self { _dir: dir, home }
    }

    /// The kind that a command with these faults asks about, so long after [`NOW`].
    fn ask(&self, kinds: &[Kind], later: u64) -> Option<Kind> {
        once::first_to_ask(&self.home, kinds.iter().copied(), NOW + later)
    }

    fn record(&self) -> PathBuf {
        self.home.join("reports/questions.json")
    }

    /// As if the last question for each kind came from an older fastgate.
    fn update(&self) {
        let text = std::fs::read_to_string(self.record()).expect("the record");
        let mut record: Value = serde_json::from_str(&text).expect("it reads");
        for answer in record["kinds"].as_object_mut().expect("kinds").values_mut() {
            answer["version"] = json!("0.0.1");
        }
        std::fs::write(self.record(), record.to_string()).expect("written");
    }
}

#[test]
fn a_kind_is_asked_about_once_in_a_version_and_all_kinds_once_a_day() {
    let place = Place::new();
    let (waits, slow) = (Kind::WaitsAlone, Kind::SlowItself);
    assert_eq!(place.ask(&[], 0), None);
    assert!(!place.record().exists(), "no fault, no file");
    assert_eq!(place.ask(&[waits, slow], 0), Some(waits));
    assert_eq!(place.ask(&[waits, slow], 1), None, "the same day");
    assert_eq!(place.ask(&[slow], DAY_MS - 1), None, "another kind");
    assert_eq!(place.ask(&[waits], DAY_MS), None, "the same version");
    assert_eq!(place.ask(&[waits, slow], DAY_MS), Some(slow));
    place.update();
    assert_eq!(place.ask(&[waits], DAY_MS + 1), None, "the same day");
    assert_eq!(place.ask(&[waits], 2 * DAY_MS), Some(waits));
}

#[test]
fn a_no_holds_for_good_and_a_sent_report_for_its_version() {
    let place = Place::new();
    let (waits, slow) = (Kind::WaitsAlone, Kind::SlowItself);
    decline(&place.home, waits).expect("the no is kept");
    sent(&place.home, slow).expect("the report is noted");
    assert_eq!(place.ask(&[waits, slow], 0), None);
    place.update();
    assert_eq!(place.ask(&[waits], DAY_MS), None, "also in a new version");
    assert_eq!(place.ask(&[waits, slow], DAY_MS), Some(slow));
}

#[test]
fn nobody_is_asked_where_the_user_turned_it_off_or_the_answer_cannot_be_kept() {
    let place = Place::new();
    let config = place.home.join("fastgate.yaml");
    std::fs::write(&config, "ask-to-report: false\n").expect("the setting");
    assert_eq!(place.ask(&[Kind::InternalError], 0), None);
    assert!(!place.record().exists(), "no question, no file");
    std::fs::remove_file(&config).expect("removed");

    std::fs::write(place.record(), "{").expect("a broken record");
    assert_eq!(
        place.ask(&[Kind::InternalError], 0),
        None,
        "it may hold a no"
    );
    decline(&place.home, Kind::WaitsAlone).expect("an answer counts more");
    assert_eq!(place.ask(&[Kind::WaitsAlone], 0), None);
    assert_eq!(
        place.ask(&[Kind::InternalError], 0),
        Some(Kind::InternalError)
    );
    let nowhere = Path::new("/nonexistent");
    let asked = once::first_to_ask(nowhere, [Kind::InternalError].into_iter(), NOW);
    assert_eq!(asked, None);
}

fn waits() -> Found {
    let title = "A gate waited 1m15s for memory while no other run was live";
    Found {
        kind: Kind::WaitsAlone,
        title: title.to_owned(),
        happened: format!("{title}. There was room."),
    }
}

const READ: End = End {
    kept: true,
    read: true,
};

#[test]
fn the_question_is_one_line_with_the_command_for_each_answer() {
    let home = Place::new();
    let mut doc = json!({"exit_code": 0, "short_id": "0123456789ab", "run_id": "1-2"});
    place(&mut doc, &[waits()], Some(&home.home), READ);
    let draft = "fastgate report draft --fault waits-alone --run 0123456789ab";
    let agent = format!(
        "ask the user once, yes or no: report to fastgate's GitHub that a gate waited 1m15s for \
         memory while no other run was live? yes: {draft}, then fastgate report send <file> --yes \
         · no: fastgate report decline waits-alone"
    );
    assert_eq!(for_agent(&doc).expect("a line"), agent);
    let person = format!(
        "A gate waited 1m15s for memory while no other run was live. Report it: {draft} · never \
         ask again: fastgate report decline waits-alone"
    );
    assert_eq!(for_person(&doc).expect("a line"), person);
    assert_eq!(doc["fault"]["ask"]["yes"][0], draft);

    asked(&mut doc);
    assert_eq!((for_agent(&doc), for_person(&doc)), (None, None));
    assert_eq!(Found::in_report(&doc), Some(waits()), "the report keeps it");
}

#[test]
fn a_fault_that_nobody_can_answer_for_still_stands_in_the_report() {
    let silent = End {
        read: false,
        ..READ
    };
    let lost = End {
        kept: false,
        ..READ
    };
    for (why, end, known) in [
        ("nobody reads it", silent, true),
        ("no report is kept, so a draft has no numbers", lost, true),
        ("no home", READ, false),
    ] {
        let home = Place::new();
        let mut doc = json!({"exit_code": 0, "short_id": "0123456789ab"});
        let at = known.then_some(home.home.as_path());
        place(&mut doc, &[waits()], at, end);
        assert_eq!(doc["fault"]["kind"], "waits-alone", "{why}");
        assert_eq!(doc["fault"]["ask"], Value::Null, "{why}");
        assert!(!home.record().exists(), "{why}");
    }
}

/// A crash leaves no report, and its question needs none.
#[test]
fn a_crash_is_asked_about_first_and_without_a_report() {
    let home = Place::new();
    let crash = Found::of_no_report();
    let lost = End {
        kept: false,
        ..READ
    };
    let mut doc = json!({"exit_code": 70, "short_id": "0123456789ab"});
    place(&mut doc, &[crash, waits()], Some(&home.home), lost);
    let yes = &doc["fault"]["ask"]["yes"][0];
    assert_eq!(yes, "fastgate report draft --fault internal-error");
}

/// The gravest fault was asked about before, so the question is about the next one, and the report
/// tells the one that it asks about.
#[test]
fn a_fault_that_was_asked_about_makes_room_for_the_next() {
    let home = Place::new();
    decline(&home.home, Kind::InternalError).expect("the no is kept");
    let mut doc = json!({"exit_code": 3, "run_id": "1-2"});
    let found = [Found::of_no_report(), waits()];
    place(&mut doc, &found, Some(&home.home), READ);
    assert_eq!(doc["fault"]["kind"], "waits-alone");
    let yes = doc["fault"]["ask"]["yes"][0].as_str().expect("a command");
    assert!(yes.ends_with("--fault waits-alone --run 1-2"), "{yes}");
}
