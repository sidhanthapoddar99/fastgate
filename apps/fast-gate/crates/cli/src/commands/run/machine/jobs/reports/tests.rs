use super::*;
use std::io::Write;

#[test]
fn a_single_text_target_cannot_pass_with_another_jobs_receipt() {
    let mut doc = passing_document();
    doc["run_id"] = json!("another-job");
    assert_refused(doc, false);
}

#[test]
fn a_single_json_target_cannot_pass_with_a_mismatched_row_or_count() {
    let mut foreign = passing_document();
    foreign["targets"][0]["name"] = json!("another-target");
    assert_refused(foreign, true);

    let mut counts = passing_document();
    counts["targets"][0]["cases"]["selected"] = json!(2);
    assert_refused(counts, true);
}

fn passing_document() -> Value {
    let counts = json!({
        "selected": 1, "passed": 1, "failed": 0, "not_run": 0, "unjudged": 0, "skipped": 0,
    });
    json!({
        "command": "run", "ok": true, "exit_code": 0, "run_id": "job",
        "targets": [{"name": "target", "status": "passed", "cases": counts}],
        "cases": counts,
        "failures": [],
        "diagnostics": [],
    })
}

fn assert_refused(document: Value, json: bool) {
    let mut file = tempfile::tempfile().unwrap();
    let worker = JobPacket {
        evidence: None,
        document,
        text: "summary: passed\n".into(),
        diagnostics: String::new(),
    };
    file.write_all(&serde_json::to_vec(&worker).unwrap())
        .unwrap();
    let checked = Packet::read(file, &RunId::new("job").unwrap(), "target", 0, vec![], None, None);
    assert!(matches!(verdict(&checked), Verdict::Unjudged(_)));
    let result = checked.and_then(|report| report.render(json));
    assert!(matches!(result, Err(refusal) if refusal.exit_code() == 3));
}

#[test]
fn a_failed_worker_at_its_cap_and_reporting_enomem_adds_a_rerun_note() {
    let (doc, printed) = cap_failure_document("allocation failed (ENOMEM)", Some(256 << 20));
    let note = doc["diagnostics"][1]["cause"].as_str().expect("cap note");
    assert!(note.contains("256.0 MiB"), "{doc}");
    assert!(note.contains("fast-gate queue exec --memory"), "{doc}");
    assert_eq!(doc["diagnostics"][1]["severity"], "warning");
    assert_eq!(doc["next_action"]["note"], note);
    assert!(printed.stdout.contains(&format!("next: {note}")));
    assert!(printed.stderr.contains(note));
}

#[test]
fn a_failure_without_both_cap_and_enomem_evidence_gets_no_note() {
    for (cause, cap) in [
        ("expected one item", Some(256 << 20)),
        ("unexpected MY_ENOMEM", Some(256 << 20)),
        ("allocation failed (ENOMEM)", None),
    ] {
        let (doc, printed) = cap_failure_document(cause, cap);
        assert_eq!(doc["diagnostics"].as_array().unwrap().len(), 1);
        assert!(doc["next_action"]["note"].is_null(), "{doc}");
        assert!(!printed.stdout.contains("--memory"));
        assert!(!printed.stderr.contains("--memory"));
    }
}

fn cap_failure_document(cause: &str, cap: Option<u64>) -> (Value, Printed) {
    let mut file = tempfile::tempfile().unwrap();
    let mut document = passing_document();
    document["ok"] = json!(false);
    document["exit_code"] = json!(1);
    document["targets"][0]["status"] = json!("failed");
    document["targets"][0]["log"] = json!("job.log");
    document["diagnostics"] = json!([{"severity": "error", "cause": cause}]);
    let worker = JobPacket {
        evidence: None,
        document,
        text: "summary: failed\n".into(),
        diagnostics: String::new(),
    };
    serde_json::to_writer(&mut file, &worker).unwrap();
    let result = Packet::read(file, &RunId::new("job").unwrap(), "target", 1, vec![], None, cap);
    assert!(matches!(verdict(&result), Verdict::Fail));
    let mut packet = result.unwrap();
    let mut printed = Printed {
        run_document: None,
        stdout: packet.worker.text,
        stderr: packet.worker.diagnostics,
        exit: packet.exit,
    };
    let doc = &mut packet.worker.document;
    crate::runview::verdict::add(&mut printed, doc, 0, None, 0, crate::frame::events::Mode::Text);
    assert_eq!(printed.exit, 1);
    assert_eq!(doc["verdict"]["state"], "red");
    assert_eq!(doc["diagnostics"][0]["cause"], cause);
    assert_eq!(doc["next_action"]["location"], "job.log");
    (packet.worker.document, printed)
}
