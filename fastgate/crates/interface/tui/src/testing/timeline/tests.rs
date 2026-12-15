//! The timeline gives the same documents every time, starts at the story, and does what its
//! header says at the seconds it names.

use super::{SECONDS, at};
use crate::testing::story;
use fastgate_status::{Commands, Part, QueueView, Status};

fn queue(doc: &Status) -> &QueueView {
    doc.queue.read().expect("the queue was read")
}

fn commands(doc: &Status) -> &Commands {
    let c = doc.commands.as_ref().and_then(Part::read);
    c.expect("the commands were read")
}

fn running(doc: &Status) -> Vec<&str> {
    let q = queue(doc);
    q.running.iter().map(|r| r.target.as_str()).collect()
}

/// Today's commands that passed and failed, and the seconds that reused passes saved.
fn today(doc: &Status) -> (u32, u32, u64) {
    let c = commands(doc);
    let days = c.days.iter().filter(|d| d.age == 0);
    let (passed, failed) = days.fold((0, 0), |(p, f), d| (p + d.passed, f + d.failed));
    let targets = c.targets.iter().filter(|t| t.age == 0);
    (
        passed,
        failed,
        targets.map(|t| t.saved_ms).sum::<u64>() / 100,
    )
}

#[test]
fn every_second_gives_the_same_document_each_time() {
    for s in 0..=SECONDS {
        assert_eq!(at(s), at(s), "second {s}");
    }
    assert_eq!(at(0), story());
}

#[test]
fn a_waiting_run_starts_when_another_ends() {
    assert_eq!(running(&at(2)), ["api", "gate", "rust"]);
    assert_eq!(running(&at(3)), ["api", "gate", "web"]);
    assert_eq!(running(&at(14)), ["gate", "web", "fastgate"]);
    assert!(queue(&at(14)).waiting.is_empty());
    let doc = at(13);
    let first = &queue(&doc).waiting[0];
    assert_eq!((first.target.as_str(), first.place), ("fastgate", 1));
}

#[test]
fn the_bars_go_on_and_one_run_ends_red() {
    let gate = |s| {
        let doc = at(s);
        let gate = queue(&doc)
            .running
            .iter()
            .find(|r| r.target == "gate")
            .cloned();
        gate.expect("the gate runs throughout").running_ms
    };
    assert_eq!((gate(0), gate(30)), (34_000, 64_000));
    let newest = |s| commands(&at(s)).runs[0].clone();
    assert_eq!(newest(14).result, "failed");
    let targets = newest(14).targets;
    assert_eq!(
        targets
            .iter()
            .map(|t| t.target.as_str())
            .collect::<Vec<_>>(),
        ["api"]
    );
    assert_eq!(newest(30).project, "prometheus-9d4a7b2e6f10");
}

#[test]
fn todays_counts_take_each_command_that_ends() {
    let (passed, failed, saved) = today(&at(0));
    assert_eq!(today(&at(SECONDS)), (passed + 4, failed + 1, saved + 1238));
    assert_eq!(
        commands(&at(SECONDS)).runs.len(),
        commands(&at(0)).runs.len() + 5
    );
}

#[test]
fn the_machine_chart_moves_on_and_keeps_ten_minutes() {
    let (start, end) = (at(0), at(SECONDS));
    let span = |d: &Status| d.recent.last().unwrap().at_ms - d.recent[0].at_ms;
    assert!(span(&end) < 600_000, "{}", span(&end));
    assert_eq!(end.recent.last().unwrap().at_ms, end.at_ms);
    // As many seconds leave the chart's start as come at its end.
    assert_eq!(end.recent.len(), start.recent.len());
    let busy = |s| {
        at(s)
            .machine
            .read()
            .unwrap()
            .busy_threads
            .unwrap()
            .to_string()
    };
    let seen: std::collections::BTreeSet<String> = (0..10).map(busy).collect();
    assert!(seen.len() > 3, "{seen:?}");
}

#[test]
fn every_second_passes_the_schema_of_status_json() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../schemas/commands");
    let read = |name: &str| -> serde_json::Value {
        let text = std::fs::read_to_string(dir.join(name)).expect("reading a schema");
        serde_json::from_str(&text).expect("a schema is JSON")
    };
    let mut schema = read("status.json");
    let mut envelope = read("envelope.json");
    envelope
        .as_object_mut()
        .expect("an object")
        .remove("$schema");
    envelope["$id"] = "envelope.json".into();
    schema["$defs"]["envelope"] = envelope;
    let validator = jsonschema::validator_for(&schema).expect("a valid schema");
    for s in 0..=SECONDS {
        let doc = super::super::tour::envelope(&at(s));
        let errors: Vec<String> = validator
            .iter_errors(&doc)
            .map(|e| format!("{e} at {}", e.instance_path()))
            .collect();
        assert!(errors.is_empty(), "second {s}: {errors:#?}");
    }
}
