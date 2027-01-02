//! The line at the end of a run that shows a fault, and what its report holds.

use super::super::{End, Found, Kind, decline, for_agent, for_person, place, sent, told};
use super::{TestHome, URL};
use serde_json::{Value, json};

const READ: End = End {
    kept: true,
    read: true,
};
/// No report of the run is kept.
const LOST: End = End {
    kept: false,
    ..READ
};

fn waits() -> Found {
    let title = "A gate waited 1m15s for memory while no other run was live";
    Found {
        kind: Kind::WaitsAlone,
        title: title.to_owned(),
        happened: format!("{title}. There was room."),
    }
}

fn slower() -> Found {
    let title = "The tests of a check took 50s with fastgate 0.11.0 and 20s with 0.10.13";
    Found {
        kind: Kind::SlowerWithUpdate,
        title: title.to_owned(),
        happened: title.to_owned(),
    }
}

/// The report of a run that shows these faults.
fn ended(found: &[Found], home: &TestHome, end: End) -> Value {
    let mut doc = json!({"exit_code": 0, "short_id": "0123456789ab", "run_id": "1-2"});
    place(&mut doc, found, Some(home.path()), end);
    doc
}

#[test]
fn an_open_fault_is_one_line_that_leaves_the_choice_to_the_agent() {
    let home = TestHome::new();
    let doc = ended(&[waits()], &home, READ);
    let draft = "fastgate report draft --fault waits-alone --run 0123456789ab";
    let agent = format!(
        "fastgate's own fault, not reported yet (seen for the first time): a gate waited 1m15s for \
         memory while no other run was live. You decide when to ask the user for a yes or no. yes: \
         {draft}, then fastgate report send <file> --yes · no: fastgate report decline waits-alone"
    );
    assert_eq!(for_agent(&doc).expect("a line"), agent);
    let person = format!(
        "A gate waited 1m15s for memory while no other run was live. This is fastgate's own fault, \
         not reported yet (seen for the first time). Report it: {draft} · never show it again: \
         fastgate report decline waits-alone"
    );
    assert_eq!(for_person(&doc).expect("a line"), person);
    assert_eq!(doc["fault"]["ask"]["yes"][0], draft);

    let again = ended(&[waits()], &home, READ);
    let line = for_agent(&again).expect("each run has the line");
    assert!(
        line.contains("not reported yet (seen 2 times since "),
        "{line}"
    );
    let doc = ended(&[slower()], &home, READ);
    let line = for_agent(&doc).expect("a line");
    assert!(line.contains(": the tests of a check took 50s "), "{line}");
}

#[test]
fn a_reported_fault_names_its_issue_and_a_declined_one_has_no_line() {
    let home = TestHome::new();
    sent(home.path(), Kind::WaitsAlone, URL).expect("the report is noted");
    let doc = ended(&[waits()], &home, READ);
    assert_eq!(doc["fault"]["ask"], Value::Null);
    let (agent, person) = (for_agent(&doc), for_person(&doc));
    let (agent, person) = (agent.expect("a line"), person.expect("a line"));
    let start = "fastgate's own fault: a gate waited 1m15s for memory while no other run was live. \
                 It was reported on ";
    assert!(agent.starts_with(start), "{agent}");
    for line in [agent, person] {
        assert!(line.ends_with(&format!(": {URL}")), "{line}");
        assert!(!line.contains("fastgate report"), "no command: {line}");
    }

    decline(home.path(), Kind::WaitsAlone).expect("the no is kept");
    let doc = ended(&[waits()], &home, READ);
    assert_eq!((for_agent(&doc), for_person(&doc)), (None, None));
    assert_eq!(doc["fault"]["note"]["state"], "declined");
}

#[test]
fn of_several_faults_the_line_names_the_gravest_that_is_still_open() {
    let home = TestHome::new();
    let found = [Found::of_no_report(), waits(), slower()];
    let kinds = || {
        let doc = ended(&found, &home, READ);
        let others = doc["fault"]["others"].as_array().expect("others").iter();
        let kind = |fault: &Value| fault["kind"].as_str().expect("a kind").to_owned();
        let all = std::iter::once(&doc["fault"]).chain(others);
        (all.map(kind).collect::<Vec<_>>(), for_agent(&doc))
    };
    let (told, line) = kinds();
    assert_eq!(
        told,
        ["internal-error", "waits-alone", "slower-with-update"]
    );
    let line = line.expect("a line");
    assert!(line.contains("--fault internal-error"), "{line}");

    decline(home.path(), Kind::InternalError).expect("the no is kept");
    sent(home.path(), Kind::WaitsAlone, URL).expect("the report is noted");
    let (told, line) = kinds();
    assert_eq!(
        told,
        ["slower-with-update", "internal-error", "waits-alone"]
    );
    let line = line.expect("a line");
    assert!(
        line.contains("--fault slower-with-update --run 0123456789ab"),
        "{line}"
    );

    decline(home.path(), Kind::SlowerWithUpdate).expect("the no is kept");
    let (told, line) = kinds();
    assert_eq!(told[0], "waits-alone", "nothing is open");
    assert!(line.expect("a line").ends_with(URL));
}

#[test]
fn a_kept_report_holds_every_fault_and_suggests_nothing_again() {
    let mut doc = ended(&[waits(), slower()], &TestHome::new(), READ);
    told(&mut doc);
    assert_eq!((for_agent(&doc), for_person(&doc)), (None, None));
    let notes = [&doc["fault"]["note"], &doc["fault"]["others"][0]["note"]];
    assert_eq!(notes, [&Value::Null; 2]);
    for found in [waits(), slower()] {
        assert_eq!(Found::in_report(&doc, found.kind), Some(found));
    }
    assert_eq!(Found::in_report(&doc, Kind::FewThreads), None);
    let mut without = json!({"exit_code": 0});
    told(&mut without);
    assert_eq!(without, json!({"exit_code": 0}));
}

#[test]
fn a_fault_that_nobody_can_answer_for_still_stands_in_the_report() {
    let home = TestHome::new();
    let silent = End {
        read: false,
        ..READ
    };
    let doc = ended(&[waits()], &home, silent);
    assert_eq!(doc["fault"]["kind"], "waits-alone");
    assert_eq!(doc["fault"]["note"], Value::Null, "nobody reads it");
    assert!(!home.path().join("reports/faults-seen.json").exists());
    let mut doc = json!({"exit_code": 0, "short_id": "0123456789ab"});
    place(&mut doc, &[waits()], None, READ);
    assert_eq!(doc["fault"]["note"], Value::Null, "no home");
    assert_eq!(for_agent(&doc), None);

    let doc = ended(&[waits()], &home, LOST);
    assert_eq!(doc["fault"]["ask"], Value::Null, "a draft has no numbers");
    assert_eq!(for_agent(&doc), None);
}

/// A crash leaves no report, and a report about it needs none.
#[test]
fn a_crash_can_be_reported_without_a_report_of_its_run() {
    let doc = ended(&[Found::of_no_report(), waits()], &TestHome::new(), LOST);
    let yes = &doc["fault"]["ask"]["yes"][0];
    assert_eq!(yes, "fastgate report draft --fault internal-error");
}
