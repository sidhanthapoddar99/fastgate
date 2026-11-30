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
    let checked = Packet::read(file, &RunId::new("job").unwrap(), "target", 0, vec![], None);
    assert!(matches!(verdict(&checked), Verdict::Unjudged(_)));
    let result = checked.and_then(|report| report.render(json));
    assert!(matches!(result, Err(refusal) if refusal.exit_code() == 3));
}
